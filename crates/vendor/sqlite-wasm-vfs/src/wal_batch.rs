//! TeamCraft addition: gathers the write-ahead log's frame writes into larger writes.
//!
//! SQLite writes each WAL frame in two calls, its 24-byte header and then its page, at the end
//! of the log; a commit is a run of frames whose last header carries the database size after the
//! commit (bytes 4..8, zero in every other frame). On a `FileSystemSyncAccessHandle` every call
//! costs about as much as the bytes it writes, so the pool's WAL files keep a commit's frames in
//! memory and write them with one call per contiguous range.
//!
//! Durability is unchanged: the write of the commit frame's page returns only after everything
//! gathered is in the file, as it did when each call wrote through. A crash before that loses
//! only frames of a transaction that hasn't committed yet, which SQLite's recovery ignores anyway
//! (it stops at the last frame with a valid commit). Anything else that looks at the file (a
//! read, its size, a truncation, a sync, closing it) writes out what is gathered first.

/// Bytes of a WAL frame header.
const FRAME_HEADER_BYTES: usize = 24;
/// Where a frame header holds the database size after a commit (big-endian `u32`, 0 if the frame
/// is not a commit's last).
const COMMIT_FIELD: std::ops::Range<usize> = 4..8;
/// The most a batch holds before it is written out, so one large transaction (whose pages SQLite
/// spills into the log before the commit) never holds the whole transaction in memory twice.
pub(crate) const MAX_BATCH_BYTES: usize = 1 << 20;

/// The gathered writes of one WAL file: one contiguous range of it.
#[derive(Default)]
pub(crate) struct WalBatch {
    /// File offset of `bytes[0]`.
    start: usize,
    bytes: Vec<u8>,
    /// Where the page of a commit frame whose header is in the batch starts: once written there,
    /// the commit is complete and the batch goes to the file.
    maybe_commit_page_at: Option<usize>,
}

impl WalBatch {
    /// Takes a write SQLite made at `offset`; `write_at` writes to the file whatever has to go
    /// there now (the batch's range, or `data` itself when it can't join the batch).
    pub(crate) fn write<E>(
        &mut self,
        data: &[u8],
        offset: usize,
        write_at: &mut impl FnMut(&[u8], usize) -> Result<(), E>,
    ) -> Result<(), E> {
        let completes_commit = self.maybe_commit_page_at == Some(offset);
        if !self.gather(data, offset) {
            self.flush(write_at)?;
            self.start = offset;
            self.bytes.extend_from_slice(data);
        }
        if completes_commit {
            return self.flush(write_at);
        }
        if let Some(page_at) = commit_page_offset(data, offset) {
            self.maybe_commit_page_at = Some(page_at);
        } else if self.maybe_commit_page_at.is_some() {
            // Something other than the commit frame's page followed its header, which SQLite
            // doesn't do: write through rather than guess where the commit ends.
            return self.flush(write_at);
        }
        if self.bytes.len() >= MAX_BATCH_BYTES {
            return self.flush(write_at);
        }
        Ok(())
    }

    /// Writes out what is gathered (nothing if empty).
    pub(crate) fn flush<E>(
        &mut self,
        write_at: &mut impl FnMut(&[u8], usize) -> Result<(), E>,
    ) -> Result<(), E> {
        self.maybe_commit_page_at = None;
        if self.bytes.is_empty() {
            return Ok(());
        }
        write_at(&self.bytes, self.start)?;
        self.bytes.clear();
        if self.bytes.capacity() > 2 * MAX_BATCH_BYTES {
            self.bytes.shrink_to(MAX_BATCH_BYTES);
        }
        Ok(())
    }

    /// Whether anything is gathered and not yet in the file.
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Adds `data` to the batch if it continues or overwrites the batch's range.
    fn gather(&mut self, data: &[u8], offset: usize) -> bool {
        let end = self.start + self.bytes.len();
        if self.bytes.is_empty() {
            return false;
        }
        if offset == end {
            self.bytes.extend_from_slice(data);
            return true;
        }
        if offset >= self.start && offset + data.len() <= end {
            let at = offset - self.start;
            self.bytes[at..at + data.len()].copy_from_slice(data);
            return true;
        }
        false
    }
}

/// If `data` is the header of a commit's last frame, where that frame's page starts.
fn commit_page_offset(data: &[u8], offset: usize) -> Option<usize> {
    let is_commit_header =
        data.len() == FRAME_HEADER_BYTES && data[COMMIT_FIELD].iter().any(|byte| *byte != 0);
    is_commit_header.then_some(offset + FRAME_HEADER_BYTES)
}

#[cfg(test)]
mod tests {
    use super::{WalBatch, FRAME_HEADER_BYTES, MAX_BATCH_BYTES};

    const PAGE: usize = 4096;
    const WAL_HEADER: usize = 32;

    #[test]
    fn a_commit_is_one_write_and_in_the_file_when_its_last_page_returns() {
        let mut file = File::default();
        let mut batch = WalBatch::default();
        let mut at = WAL_HEADER;
        for frame in 0..3 {
            let is_last = frame == 2;
            batch.write(&header(is_last), at, &mut file.writer()).unwrap();
            batch.write(&[frame as u8; PAGE], at + FRAME_HEADER_BYTES, &mut file.writer()).unwrap();
            at += FRAME_HEADER_BYTES + PAGE;
            if !is_last {
                assert!(file.writes.is_empty(), "nothing written before the commit");
            }
        }
        assert_eq!(file.writes, vec![(WAL_HEADER, 3 * (FRAME_HEADER_BYTES + PAGE))]);
        assert!(batch.is_empty());
        assert_eq!(file.bytes[at - 1], 2);
    }

    #[test]
    fn a_crash_before_the_commit_page_keeps_the_commits_before_it() {
        let mut file = File::default();
        let mut batch = WalBatch::default();
        let first_end = commit(&mut batch, &mut file, WAL_HEADER, 2, 1);
        let on_disk = file.bytes.clone();
        // The next transaction: every frame but the commit's page, then the tab dies.
        batch.write(&header(false), first_end, &mut file.writer()).unwrap();
        batch.write(&[9; PAGE], first_end + FRAME_HEADER_BYTES, &mut file.writer()).unwrap();
        let commit_header_at = first_end + FRAME_HEADER_BYTES + PAGE;
        batch.write(&header(true), commit_header_at, &mut file.writer()).unwrap();
        drop(batch);
        assert_eq!(file.bytes, on_disk, "the first commit whole, nothing of the second");
    }

    #[test]
    fn overwriting_a_gathered_frame_changes_the_batch() {
        let mut file = File::default();
        let mut batch = WalBatch::default();
        batch.write(&header(false), WAL_HEADER, &mut file.writer()).unwrap();
        batch.write(&[1; PAGE], WAL_HEADER + FRAME_HEADER_BYTES, &mut file.writer()).unwrap();
        batch.write(&[2; PAGE], WAL_HEADER + FRAME_HEADER_BYTES, &mut file.writer()).unwrap();
        assert!(file.writes.is_empty());
        batch.flush(&mut file.writer()).unwrap();
        assert_eq!(file.bytes[WAL_HEADER + FRAME_HEADER_BYTES], 2);
    }

    #[test]
    fn a_write_elsewhere_writes_out_the_batch_first() {
        let mut file = File::default();
        let mut batch = WalBatch::default();
        batch.write(&header(false), WAL_HEADER, &mut file.writer()).unwrap();
        batch.write(&[1; 32], 0, &mut file.writer()).unwrap();
        assert_eq!(file.writes, vec![(WAL_HEADER, FRAME_HEADER_BYTES)]);
        batch.flush(&mut file.writer()).unwrap();
        assert_eq!(file.writes, vec![(WAL_HEADER, FRAME_HEADER_BYTES), (0, 32)]);
    }

    #[test]
    fn a_large_transaction_is_written_in_bounded_batches() {
        let mut file = File::default();
        let mut batch = WalBatch::default();
        let frames = 2 * MAX_BATCH_BYTES / (FRAME_HEADER_BYTES + PAGE) + 1;
        commit(&mut batch, &mut file, WAL_HEADER, frames, 3);
        assert!(file.writes.len() >= 2, "{:?}", file.writes);
        assert!(file.writes.iter().all(|(_, len)| *len <= MAX_BATCH_BYTES + PAGE));
        assert!(batch.is_empty());
    }

    #[test]
    fn a_failed_write_keeps_the_batch() {
        let mut batch = WalBatch::default();
        batch.write(&header(true), WAL_HEADER, &mut ok).unwrap();
        let failed = batch.write(&[1; PAGE], WAL_HEADER + FRAME_HEADER_BYTES, &mut |_: &[u8], _| Err(()));
        assert_eq!(failed, Err(()));
        assert!(!batch.is_empty(), "kept, so SQLite's error leaves nothing half-forgotten");
    }

    /// Writes a transaction of `frames` frames from `at`; returns where it ends.
    fn commit(batch: &mut WalBatch, file: &mut File, mut at: usize, frames: usize, fill: u8) -> usize {
        for frame in 0..frames {
            batch.write(&header(frame + 1 == frames), at, &mut file.writer()).unwrap();
            batch.write(&[fill; PAGE], at + FRAME_HEADER_BYTES, &mut file.writer()).unwrap();
            at += FRAME_HEADER_BYTES + PAGE;
        }
        at
    }

    fn header(is_commit: bool) -> [u8; FRAME_HEADER_BYTES] {
        let mut header = [0xAA; FRAME_HEADER_BYTES];
        header[4..8].copy_from_slice(&u32::from(is_commit).to_be_bytes());
        header
    }

    fn ok(_: &[u8], _: usize) -> Result<(), ()> {
        Ok(())
    }

    #[derive(Default)]
    struct File {
        bytes: Vec<u8>,
        writes: Vec<(usize, usize)>,
    }

    impl File {
        fn writer(&mut self) -> impl FnMut(&[u8], usize) -> Result<(), ()> + '_ {
            |data, offset| {
                if self.bytes.len() < offset + data.len() {
                    self.bytes.resize(offset + data.len(), 0);
                }
                self.bytes[offset..offset + data.len()].copy_from_slice(data);
                self.writes.push((offset, data.len()));
                Ok(())
            }
        }
    }
}
