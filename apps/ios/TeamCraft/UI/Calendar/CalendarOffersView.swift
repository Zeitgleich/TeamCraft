import SwiftUI

/// "Add shared calendar" (docs/calendar.md §5.4): the calendars colleagues offer to everyone in the
/// team, by their owners' names (a calendar's own is sealed for the people who have it). Adding one
/// asks the owner's devices for it, which can take until one of them is online; the row says so
/// until then, and the request can be taken back.
struct CalendarOffersView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let store: CalendarStore

  private enum Reading { case running, done, failed }

  @State private var offers: [CalendarOffer] = []
  @State private var maybeNextAfter: String?
  @State private var reading = Reading.running

  var body: some View {
    NavigationStack {
      List {
        Section {
          ForEach(offers) { offer in
            OfferRow(offer: offer, isAdded: store.byId[offer.calendarId] != nil)
          }
          statusRow
        } footer: {
          Text("calendar_offers_hint")
        }
      }
      .navigationTitle("calendar_offers_title")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar { ToolbarItem(placement: .confirmationAction) { Button("done") { dismiss() } } }
    }
    // Read when the sheet opens and per "Show more" or "Try again": no polling.
    .task { await read() }
    .task(id: model.changeCount) { await store.refresh(model) }
  }

  @ViewBuilder
  private var statusRow: some View {
    switch reading {
    case .running: ProgressView().frame(maxWidth: .infinity)
    case .failed:
      Text("calendar_offers_failed").foregroundStyle(Theme.danger)
      Button("retry") { Task { await read() } }
    case .done:
      if maybeNextAfter != nil {
        Button("calendar_offers_more") { Task { await read() } }
      } else if offers.isEmpty {
        Text("calendar_offers_empty").foregroundStyle(Theme.textMuted)
      }
    }
  }

  private func read() async {
    reading = .running
    guard let page = await model.calendarOffers(after: maybeNextAfter) else {
      // Closing the sheet cancels the read; nothing failed then.
      if !Task.isCancelled { reading = .failed }
      return
    }
    let known = Set(offers.map(\.id))
    offers += page.offers.filter { !known.contains($0.id) }
    maybeNextAfter = page.maybeNextAfter
    reading = .done
  }
}

private struct OfferRow: View {
  @Environment(AppModel.self) private var model
  let offer: CalendarOffer
  let isAdded: Bool

  @State private var isRequested: Bool
  @State private var isRunning = false
  @State private var maybeFailure: AppFailure?

  init(offer: CalendarOffer, isAdded: Bool) {
    self.offer = offer
    self.isAdded = isAdded
    _isRequested = State(initialValue: offer.isRequested == true)
  }

  var body: some View {
    let name = offer.owner.displayName
    CalendarSharingRow(
      title: Text(verbatim: name),
      maybeNote: isWaiting ? "calendar_offers_requested" : ShareLevel(wire: offer.level).text,
      maybeFailure: maybeFailure
    ) {
      SenderAvatar(name: name, userId: offer.owner.id, size: 36)
    } trailing: {
      if isAdded {
        Text("calendar_offers_added").foregroundStyle(Theme.textMuted)
      } else if isRunning {
        ProgressView()
      } else {
        Button(isWaiting ? LocalizedStringKey("cancel") : LocalizedStringKey("calendar_offers_add"), action: change)
          .buttonStyle(.borderless)
          .accessibilityLabel(Text(isWaiting ? "calendar_offers_cancel_of \(name)" : "calendar_offers_add_of \(name)"))
      }
    }
  }

  private var isWaiting: Bool { isRequested && !isAdded }

  private func change() {
    let wantsIt = !isWaiting
    isRunning = true
    maybeFailure = nil
    Task {
      maybeFailure = await model.requestOfferedCalendar(offer.calendarId, wantsIt: wantsIt)
      if maybeFailure == nil { isRequested = wantsIt }
      isRunning = false
    }
  }
}
