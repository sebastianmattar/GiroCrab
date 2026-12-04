import XCTest
import GiroCrabCore
@testable import GiroCrabUI

/// The list loads one page (whole days) and appends further pages in the background.
@MainActor
final class BookingPagingTests: XCTestCase {
    private var model: AppModel!

    override func setUp() async throws {
        model = AppModel(options: LaunchOptions(arguments: ["--demo-seed"], environment: [:]))
        XCTAssertEqual(model.vaultState, .open)
        XCTAssertNil(model.errorMessage)
    }

    override func tearDown() async throws { model = nil }

    /// Everything matching the current filter, as the core orders it.
    private func allMatching() throws -> [Booking] {
        var filter = model.currentFilter
        filter.limit = 0
        return try XCTUnwrap(model.vault).listTransactions(filter: filter).transactions
    }

    private func loadFirstPage(of size: UInt32) {
        model.appendPageSize = 7
        model.listLimit = size
        model.reloadBookings()
    }

    private func awaitCount(above count: Int) async throws {
        for _ in 0..<300 {
            if model.bookings.count > count, !model.isLoadingMoreBookings { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTFail("The next page did not arrive")
    }

    func testFirstPageEndsOnAWholeDay() throws {
        let all = try allMatching()
        XCTAssertGreaterThan(all.count, 40)
        loadFirstPage(of: 20)
        XCTAssertGreaterThanOrEqual(model.bookings.count, 20)
        XCTAssertLessThan(model.bookings.count, all.count)
        XCTAssertEqual(model.bookings.map(\.id), Array(all.prefix(model.bookings.count)).map(\.id))
        XCTAssertNotEqual(all[model.bookings.count].bookingDate, model.bookings.last?.bookingDate, "a day is never split")
        XCTAssertTrue(model.hasMoreBookings)
        XCTAssertEqual(model.bookingCountLabel, all.count)
        // each day card sums the whole day
        for day in model.dayGroups {
            XCTAssertEqual(day.sum, all.filter { $0.bookingDate == day.date }.reduce(0) { $0 + $1.amountCents }, day.date)
        }
    }

    func testLoadMoreAppendsPagesUntilEverythingIsLoaded() async throws {
        let all = try allMatching()
        loadFirstPage(of: 20)
        var rounds = 0
        while model.hasMoreBookings {
            let before = model.bookings.count
            model.loadMoreBookings()
            XCTAssertTrue(model.isLoadingMoreBookings)
            XCTAssertEqual(model.bookings.count, before, "the page arrives in the background")
            try await awaitCount(above: before)
            XCTAssertEqual(model.listLimit, UInt32(model.bookings.count))
            rounds += 1
            XCTAssertLessThan(rounds, 100)
        }
        XCTAssertGreaterThan(rounds, 1, "several pages were appended")
        XCTAssertEqual(model.bookings.map(\.id), all.map(\.id), "same order, nothing twice, nothing missing")
        XCTAssertEqual(model.dayGroups.flatMap { $0.bookings.map(\.id) }, all.map(\.id))
        model.loadMoreBookings()
        XCTAssertFalse(model.isLoadingMoreBookings, "nothing left to load")
    }

    func testAnEditReloadsWhatIsOnScreen() async throws {
        loadFirstPage(of: 20)
        let first = model.bookings.count
        model.loadMoreBookings()
        try await awaitCount(above: first)
        let loaded = model.bookings.map(\.id)
        let booking = try XCTUnwrap(model.bookings.last)
        model.setChecked(!booking.checked, for: booking)
        XCTAssertEqual(model.bookings.map(\.id), loaded, "the list keeps its length after an edit")
        XCTAssertEqual(model.bookings.last?.checked, !booking.checked)
    }

    /// ⌘A selects every booking matching the filter, not only the loaded pages (#1696).
    func testSelectAllLoadsAndSelectsEveryBooking() async throws {
        let all = try allMatching()
        loadFirstPage(of: 20)
        XCTAssertTrue(model.hasMoreBookings)
        model.selectAllBookings()
        XCTAssertTrue(model.isSelectingAllBookings)
        XCTAssertFalse(model.isMultiSelection, "no partial selection while the rest loads")
        try await awaitSelectAll()
        XCTAssertFalse(model.hasMoreBookings)
        XCTAssertEqual(model.bookings.map(\.id), all.map(\.id))
        XCTAssertEqual(model.selectedBookingIDs, Set(all.map(\.id)))
        XCTAssertEqual(model.selectedBookingIDs.count, model.bookingCountLabel)
        // the sum and every action on the selection cover all bookings
        let sums = Dictionary(grouping: all, by: \.currency).mapValues { $0.reduce(Int64(0)) { $0 + $1.amountCents } }
        XCTAssertEqual(Dictionary(uniqueKeysWithValues: model.selectionTotals.map { ($0.currency, $0.cents) }), sums)
        let first = try XCTUnwrap(model.bookings.first)
        XCTAssertEqual(Set(model.categorizeTargets(for: first).map(\.id)), Set(all.map(\.id)))
        // an edit keeps the whole list loaded
        model.setChecked(!first.checked, for: first)
        XCTAssertEqual(model.bookings.count, all.count)
    }

    func testAFullReloadCancelsSelectAll() async throws {
        let account = try XCTUnwrap(model.allAccounts.first { $0.kind == .checking })
        loadFirstPage(of: 20)
        model.selectAllBookings()
        XCTAssertTrue(model.isSelectingAllBookings)
        model.sidebarSelection = .account(account.id) // synchronous full reload
        XCTAssertFalse(model.isSelectingAllBookings)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertFalse(model.isMultiSelection, "the old list's bookings are not selected")
    }

    private func awaitSelectAll() async throws {
        for _ in 0..<300 where model.isSelectingAllBookings || model.selectAllAfterReload {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertFalse(model.isSelectingAllBookings)
        XCTAssertFalse(model.selectAllAfterReload)
    }

    func testANewerSelectionSupersedesSelectAll() async throws {
        loadFirstPage(of: 20)
        let row = try XCTUnwrap(model.bookings.dropFirst().first)
        model.selectAllBookings()
        XCTAssertTrue(model.isSelectingAllBookings)
        model.selectBooking(row.id) // click while the rest loads
        XCTAssertFalse(model.isSelectingAllBookings)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(model.selectedBookingIDs, [row.id], "the click is not overwritten")
    }

    func testACommandClickSupersedesSelectAll() async throws {
        loadFirstPage(of: 20)
        let first = try XCTUnwrap(model.bookings.first)
        let second = try XCTUnwrap(model.bookings.dropFirst().first)
        model.selectBooking(first.id)
        model.selectBooking(second.id, toggle: true)
        XCTAssertEqual(model.selectedBookingIDs, [first.id, second.id])
        model.selectAllBookings()
        XCTAssertTrue(model.isSelectingAllBookings)
        // ⌘-click removes a row other than the one in the inspector: only the set changes
        let removed = model.selectedBookingID == first.id ? second.id : first.id
        model.selectBooking(removed, toggle: true)
        XCTAssertFalse(model.isSelectingAllBookings)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(model.selectedBookingIDs.count, 1, "the ⌘-click is not overwritten")
    }

    /// ⌘A while the search still loads: it waits for the new list instead of
    /// selecting the previous list's rows.
    func testSelectAllWaitsForAListStillLoading() async throws {
        loadFirstPage(of: 20)
        let name = try XCTUnwrap(model.bookings.first { !$0.counterparty.isEmpty }?.counterparty)
        model.searchText = name // the search reloads after a short pause
        XCTAssertTrue(model.isReloadingList)
        model.selectAllBookings()
        XCTAssertTrue(model.selectAllAfterReload)
        XCTAssertFalse(model.isMultiSelection, "the previous list's rows are not selected")
        try await awaitSelectAll()
        XCTAssertFalse(model.isReloadingList)
        let matching = try allMatching()
        XCTAssertFalse(matching.isEmpty)
        XCTAssertEqual(model.selectedBookingIDs, Set(matching.map(\.id)), "the new list's bookings")
    }

    /// The filter changed but its list has not arrived (or failed to load): further pages
    /// continue the list on screen instead of appending the new filter's rows to it.
    func testFurtherPagesContinueTheListOnScreen() async throws {
        let all = try allMatching()
        loadFirstPage(of: 20)
        let before = model.bookings.count
        model.suspendsFilterReloads = true // the new list is never loaded
        model.statusFilter = .new
        model.suspendsFilterReloads = false
        XCTAssertEqual(model.listFilter.checked, false)
        model.selectAllBookings()
        try await awaitSelectAll()
        XCTAssertGreaterThan(model.bookings.count, before)
        XCTAssertEqual(model.bookings.map(\.id), all.map(\.id), "one list, not two mixed")
        XCTAssertEqual(model.selectedBookingIDs, Set(all.map(\.id)))
    }

    /// A checked row kept in place in „Neu“ does not match the filter: the next page starts
    /// at the right booking and ⌘A selects exactly the matching ones.
    func testSelectAllSkipsTheLingeringRowAndNoMatchingBooking() async throws {
        model.statusFilter = .new
        loadFirstPage(of: 5)
        XCTAssertTrue(model.hasMoreBookings)
        let booking = try XCTUnwrap(model.bookings.first)
        model.selectedBookingID = booking.id
        model.setChecked(true, for: booking)
        XCTAssertTrue(model.bookings.contains { $0.id == booking.id }, "the row lingers")
        let matching = try allMatching()
        XCTAssertFalse(matching.contains { $0.id == booking.id })
        XCTAssertGreaterThan(matching.count, model.loadedMatchingCount)
        model.selectAllBookings()
        try await awaitSelectAll()
        XCTAssertEqual(model.selectedBookingIDs, Set(matching.map(\.id)))
        XCTAssertFalse(model.bookings.contains { $0.id == booking.id }, "the selection moved on")
        XCTAssertEqual(model.bookings.map(\.id), matching.map(\.id), "nothing skipped, nothing twice")
    }

    /// Another account or period ends a multiple selection: kept, it would cover only the
    /// rows the new list happens to share with the old one.
    func testChangingTheSidebarSelectionOrPeriodDropsTheMultipleSelection() async throws {
        let account = try XCTUnwrap(model.allAccounts.first { $0.kind == .checking })
        model.sidebarSelection = .account(account.id)
        loadFirstPage(of: 20)
        model.selectAllBookings()
        try await awaitSelectAll()
        XCTAssertTrue(model.isMultiSelection)
        model.sidebarSelection = .allAccounts
        XCTAssertFalse(model.isMultiSelection)
        XCTAssertLessThanOrEqual(model.selectedBookingIDs.count, 1)

        model.selectAllBookings()
        try await awaitSelectAll()
        XCTAssertTrue(model.isMultiSelection)
        model.period = model.period == .all ? .months12 : .all
        XCTAssertFalse(model.isMultiSelection)
    }

    func testAFullReloadDropsAPageStillOnItsWay() async throws {
        let account = try XCTUnwrap(model.allAccounts.first { $0.kind == .checking })
        loadFirstPage(of: 20)
        model.loadMoreBookings()
        XCTAssertTrue(model.isLoadingMoreBookings)
        model.sidebarSelection = .account(account.id) // synchronous full reload
        XCTAssertFalse(model.isLoadingMoreBookings)
        let expected = model.bookings.map(\.id)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(model.bookings.map(\.id), expected, "the old list's page is not appended")
        XCTAssertTrue(model.bookings.allSatisfy { $0.accountId == account.id })
    }

    func testStatusFilterIsAppliedByTheCore() throws {
        let all = try allMatching()
        let new = all.filter { !$0.checked }
        XCTAssertFalse(new.isEmpty)
        model.statusFilter = .new
        XCTAssertEqual(model.currentFilter.checked, false)
        XCTAssertTrue(model.bookings.allSatisfy { !$0.checked })
        XCTAssertEqual(model.bookingCountLabel, new.count, "the count covers all pages")
        XCTAssertEqual(model.bookings.map(\.id), Array(new.prefix(model.bookings.count)).map(\.id))

        // checking the selected booking: its row stays until the selection moves on
        let booking = try XCTUnwrap(model.bookings.first)
        let next = try XCTUnwrap(model.bookings.dropFirst().first)
        model.selectedBookingID = booking.id
        model.setChecked(true, for: booking)
        XCTAssertTrue(model.bookings.contains { $0.id == booking.id })
        XCTAssertEqual(model.selectedBooking?.id, booking.id)
        XCTAssertEqual(model.selectedBooking?.checked, true)
        model.selectedBookingID = next.id
        XCTAssertFalse(model.bookings.contains { $0.id == booking.id })

        model.statusFilter = .checked
        XCTAssertTrue(model.bookings.allSatisfy(\.checked))
        XCTAssertTrue(model.bookings.contains { $0.id == booking.id })
        model.statusFilter = .all
        XCTAssertNil(model.currentFilter.checked)
        XCTAssertEqual(model.bookingCountLabel, all.count)
    }

    func testRevealLoadsBackToAnOlderBooking() async throws {
        let all = try allMatching()
        let oldest = try XCTUnwrap(all.last)
        loadFirstPage(of: 20)
        XCTAssertFalse(model.bookings.contains { $0.id == oldest.id })
        model.revealBooking(oldest.id)
        for _ in 0..<200 where model.selectedBookingID != oldest.id {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(model.selectedBookingID, oldest.id)
        XCTAssertEqual(model.selectedBooking?.id, oldest.id, "the booking is loaded")
        XCTAssertTrue(model.dayGroups.contains { $0.date == oldest.bookingDate })
    }

    /// Ende reaches the oldest booking of the whole list in one press, not the last of the
    /// first page (#2372).
    func testEndLoadsTheRestAndSelectsTheOldestBooking() async throws {
        let all = try allMatching()
        loadFirstPage(of: 20)
        let firstPage = model.bookings.count
        XCTAssertTrue(model.hasMoreBookings)
        model.moveSelectionToEnd()
        XCTAssertEqual(model.selectedBookingID, model.bookings.last?.id, "the end of the loaded rows at once")
        try await awaitCount(above: firstPage)
        XCTAssertFalse(model.hasMoreBookings, "one press loads the whole rest")
        XCTAssertEqual(model.bookings.map(\.id), all.map(\.id))
        XCTAssertEqual(model.selectedBookingID, all.last?.id)
    }

    func testASelectionWhileTheRestLoadsIsKept() async throws {
        loadFirstPage(of: 20)
        let firstPage = model.bookings.count
        model.moveSelectionToEnd()
        model.moveSelection(-1)
        let chosen = try XCTUnwrap(model.selectedBookingID)
        try await awaitCount(above: firstPage)
        XCTAssertEqual(model.selectedBookingID, chosen, "no jump away from the newer selection")
    }

    /// ↑ then ↓ while the rest loads ends on the row Ende chose: still a newer selection.
    func testUpAndDownWhileTheRestLoadsCancelsTheEndMove() async throws {
        loadFirstPage(of: 20)
        let firstPage = model.bookings.count
        model.moveSelectionToEnd()
        let end = try XCTUnwrap(model.selectedBookingID)
        model.moveSelection(-1)
        model.moveSelection(1)
        XCTAssertEqual(model.selectedBookingID, end, "back on the same row")
        try await awaitCount(above: firstPage)
        XCTAssertEqual(model.selectedBookingID, end, "the newer key presses win over the pending Ende")
    }
}
