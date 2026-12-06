// Decodes and scales pictures off the page's thread (src/picture_worker.rs, #2659). WebKit (the
// Linux and macOS apps, Safari) decodes a picture drawn into a canvas on the thread that draws it, so
// on the page every 12-megapixel photo held the window for up to a second on a two-core machine.
//
// The page sends one picture at a time:
//   { id, blob, type: 'image/jpeg' | 'image/png', steps: [[maxSide, quality], ...], maxBytes }
// The picture is decoded once, upright by its EXIF orientation, and encoded at each step in turn
// (never enlarged) until the result has at most `maxBytes` bytes (no limit when it is null); the
// last step's result is the answer otherwise. Answers: { id, blob }, or { id, error } for a picture
// this worker can't decode, or { id, error, isUnsupported: true } where this browser can't draw in
// a worker at all (the page then draws on its own thread, as before).

const isSupported =
  typeof createImageBitmap === 'function' &&
  typeof OffscreenCanvas === 'function' &&
  typeof OffscreenCanvas.prototype.convertToBlob === 'function';

self.onmessage = async (event) => {
  const request = event.data || {};
  if (!isSupported) {
    self.postMessage({ id: request.id, error: 'no OffscreenCanvas in workers', isUnsupported: true });
    return;
  }
  try {
    const blob = await scaled(request.blob, request.type, request.steps, request.maxBytes);
    self.postMessage({ id: request.id, blob });
  } catch (error) {
    self.postMessage({ id: request.id, error: String((error && error.message) || error) });
  }
};

async function scaled(source, type, steps, maxBytes) {
  const bitmap = await decoded(source);
  try {
    let canvas = null;
    let blob = null;
    for (const [maxSide, quality] of steps) {
      const [width, height] = fitted(bitmap.width, bitmap.height, maxSide);
      if (!canvas || canvas.width !== width || canvas.height !== height) {
        canvas = new OffscreenCanvas(width, height);
        const context = canvas.getContext('2d');
        context.imageSmoothingQuality = 'high';
        context.drawImage(bitmap, 0, 0, width, height);
      }
      blob = await canvas.convertToBlob({ type, quality });
      if (maxBytes == null || blob.size <= maxBytes) return blob;
    }
    return blob;
  } finally {
    bitmap.close();
  }
}

// Upright, as an <img> draws it. An engine that doesn't know the option yet decodes as it does by
// default.
async function decoded(source) {
  try {
    return await createImageBitmap(source, { imageOrientation: 'from-image' });
  } catch (error) {
    if (error && error.name === 'TypeError') return createImageBitmap(source);
    throw error;
  }
}

// The size of a `width` × `height` picture with its longer side at most `maxSide`, as
// `raster::target_size` computes it for a raster picture.
function fitted(width, height, maxSide) {
  const longest = Math.max(width, height);
  const target = Math.min(longest, maxSide);
  const scale = (side) => Math.min(target, Math.max(1, Math.floor((side * target) / longest)));
  return [scale(width), scale(height)];
}
