import Foundation
import SwiftUI
import Observation
import UniformTypeIdentifiers
import ImageIO
import GiroCrabCore

@MainActor
@Observable
public final class AppModel {
    enum VaultState: Equatable {
        /// First start: the demo is being prepared; a loading view shows meanwhile.
        case starting
        case locked
        case unlocking
        case open
        case failed(String)
    }

    let options: LaunchOptions
    /// A swapped-in vault (unlock, demo ↔ own) shows its own sidebar badges: the counts are read again.
    /// Any vault swap cancels a running Advanzia workflow.
    private(set) var vault: Vault? {
        didSet {
            vaultRevision &+= 1
            refundPickerBooking = nil
            refundUndo = nil
            offlineStore.loanPaymentRequest = nil
            showRuleEditor = false
            ruleDraft = nil
            advanziaWorkflow?.cancel()
            // connection ids belong to one vault: the demo must not show the own vault's progress
            historyIncomplete = [:]
            if vault != nil { refreshSidebarCounts() }
        }
    }
    /// Counts vault swaps (unlock, lock, demo ↔ own): views that cache vault data reload when it changes.
    private(set) var vaultRevision = 0
    /// Securities depot view: inventory or activities (toolbar on macOS, header on iOS).
    var depotTab: DepotTab = .positions
    /// Manual loans (GitHub #36), see ManualLoansUI.swift.
    @ObservationIgnored let loanStore = ManualLoanStore()
    /// Sachwerte (GitHub #87), see TangibleAssetsUI.swift.
    @ObservationIgnored let assetStore = AssetStore()
    /// Crypto holdings (#1836), see CryptoHoldingsUI.swift.
    @ObservationIgnored let cryptoStore = CryptoStore()
    /// Offline accounts and manual bookings (#679, #81), see OfflineAccountsUI.swift.
    @ObservationIgnored let offlineStore = OfflineStore()
    var vaultState: VaultState = .locked {
        // The external analysis serves only while the own vault is shown (#136).
        didSet {
            guard oldValue != vaultState else { return }
            reconcileLocalApiServer()
            // A link held on the lock screen or while unlocking (docs/payment-link.md).
            if vaultState == .open { resumePaymentLink() }
            #if os(macOS)
            // the idle interval starts at the unlock, also when no check saw the lock
            if vaultState == .open { MacAutoLock.shared?.vaultOpened() }
            #endif
        }
    }
    /// The vault is open and the lock screen shows the crab's unlock hop for a moment.
    var unlockCelebrating = false

    // Data
    var groups: [AccountGroup] = [] {
        // Dock badge: unchecked bookings of the own vault; locking (ownVault
        // is gone before the lists are emptied) keeps the last known count.
        didSet {
            if dockBadge.record(newCount, ownVaultOpen: holdsRealData) { dockBadge.show() }
        }
    }
    @ObservationIgnored private let dockBadge = DockBadge()
    /// "Nach Gruppe" sidebar view (user groups, then "Ohne Gruppe").
    var userGroups: [UserGroup] = []
    /// Lookups for booking rows (see `rebuildAccountIndex`).
    var accountsByID: [Int64: Account] = [:]
    var accountMarkers: [Int64: AccountMarker] = [:] { didSet { refreshAccountMarkerVisibility() } }
    /// Custom label for „Ohne Kategorie“ (vault setting `ui.uncategorized_name`, #597); empty = default.
    var uncategorizedName = ""
    var categories: [GiroCrabCore.Category] = [] {
        didSet {
            categoriesRequest = categorySumsRequest
            categoriesAwaitRefresh = false
            refreshOtherCurrencies()
        }
    }
    /// What `categories` were loaded for: a column without a booking list reloads them only
    /// when it needs other sums (#1413).
    @ObservationIgnored var categoriesRequest: CategorySumsRequest?
    /// A background refresh (sync, merge, filter change) is to bring new sums.
    @ObservationIgnored var categoriesAwaitRefresh = false
    /// A sync or merge may have filled a category of the scope: the next published selection load
    /// reloads the set, also when a search replaced the sync's load (`loadScopeCategories` clears it).
    @ObservationIgnored var scopeCategoriesAwaitRefresh = false
    /// "Zusätzlich" next to the sidebar totals (#1049): per category (with subcategories) what it holds in
    /// currencies other than EUR, which its total leaves out. Empty when no booking has another currency.
    var categoryOtherTotals: [Int64: [CurrencyAmount]] = [:]
    /// "Zusätzlich" in the KPI tiles (#1049): the same tiles for each currency other than EUR.
    var otherCurrencyFlows: [CurrencyFlow] = []
    @ObservationIgnored var otherCurrenciesTask: Task<Void, Never>?
    /// Live tags in list order with their booking counts (#228).
    var tags: [GiroCrabCore.Tag] = []
    var categoryTree: [CategoryNode] = []
    var bookings: [Booking] = [] { didSet { rebuildBookingIndex(); loadListSuggestions(); refreshAccountMarkerVisibility() } }
    /// Booking rows show which account they belong to (more than one account in the list).
    /// Stored and set with the list instead of computed from `sidebarSelection`: every row reads
    /// it, so a computed value made all visible rows re-run at the click, with the old bookings.
    var showsAccountMarkers = false
    /// Derived from `bookings` once per reload instead of on every view access.
    var dayGroups: [DayGroup] = [] {
        didSet { (streamItems, streamSlots) = StreamItem.flatten(dayGroups) }
    }
    /// `dayGroups` flattened into headers and rows for the lazy booking stream.
    private(set) var streamItems: [StreamItem] = []
    /// Scroll targets of days and bookings in `streamItems` (read in actions, not observed).
    @ObservationIgnored private(set) var streamSlots = StreamSlots()
    @ObservationIgnored var bookingIndexByID: [Booking.ID: Int] = [:]
    var page: BookingPage?
    /// Balance after each loaded booking and per loaded day (#577); empty unless
    /// Ansicht › Saldo anzeigen and the selection is accounts (`listHasBalances`).
    var listBalances = ListBalances()
    /// Watches Ansicht › Saldo anzeigen, which the settings window can change too.
    @ObservationIgnored private var runningBalanceObserver: NSKeyValueObservation?
    /// Order evidence of the current selection, one entry per booking currency
    /// (never added up), primary currency first (#337); the tiles and the
    /// header read `orderAccountSummary` / `orderSelectionCurrency` from it.
    var orderCurrencySummaries: [OrderCurrencySummary] = []
    /// Bumped whenever the effective total set changes (#337: account / group
    /// switch, group move). The overall money figures (cashflow card) follow
    /// it — the booking list count alone does not move, it is a proof view.
    var totalsVersion = 0
    /// Flows of the selected account/group in the selected period; nil = not loaded yet.
    var selectionFlow: (consumption: Int64, invested: Int64, income: Int64)? { didSet { refreshOtherCurrencies() } }
    /// „Ohne Kategorie“ badge while list filters narrow the sums; nil = the accounts' own counts (#357).
    var uncategorizedFilteredCount: Int?
    var dashboard: InvestmentDashboard?
    var merchantStats: MerchantStats?
    /// The same history restricted to the booking's own account (#299).
    var merchantAccountStats: (accountId: Int64, stats: MerchantStats)?
    /// Category earlier bookings of the selected booking's payee got (#664); nil = none.
    var categorySuggestion: CategorySuggestion?
    /// The same for the uncategorised rows of the list, by booking.
    var listSuggestions: [Booking.ID: CategorySuggestion] = [:]
    var rules: [Rule] = []
    var history: [DailyBalance] = []
    /// Monthly sums of the selected category incl. subcategories (chart above its bookings, #502).
    var categoryHistory: [CategoryPeriodSum] = []
    /// What the selected category holds in currencies other than EUR (#1049): "Zusätzlich: …" in the header.
    var categoryOtherCurrencies: [CurrencyAmount] = []
    /// Bar width of the category chart (#557); `.automatic` follows the global setting (months if that is automatic too).
    var categoryBarUnit: BalanceBarUnit = .automatic
    var advanziaWorkflow: AdvanziaWorkflow?
    var connections: [BankConnection] = [] {
        didSet { refreshDocumentsOff() }
    }
    /// Connections whose bank delivers documents but whose retrieval is switched off ("Dokumente
    /// abrufen"). Kept here so views never ask the core while they render (`refreshDocumentsOff`).
    var documentsOffConnectionIDs: Set<Int64> = []
    /// Login with accounts that another login already delivers: asks which to fetch (#346).
    var accountSelectionConnection: BankConnection?
    var settings: [SettingEntry] = []
    /// "off" (default), "duckduckgo" or "google" – normalised by the core
    /// (legacy "1"/"true" from the old toggle count as "google").
    var logoProvider = "off"
    var onlineLogos: Bool { logoProvider != "off" }
    /// Händlererkennung (#1373, Einstellungen › Händler). Off, bookings show their counterparty
    /// without merchant name or logo: no logo domain to edit, no logo tip.
    var merchantRecognitionEnabled = true
    /// Bumped when the merchant settings may have changed (own change, iCloud merge, sync):
    /// Einstellungen › Händler reads its list again.
    var merchantSettingsRevision = 0
    /// Merchant setting changes queued so far; only the newest reloads the views (`changeMerchants`).
    @ObservationIgnored var merchantWriteCount = 0
    /// Not observed: signets read it in their body (`cachedLogo`), and filling it
    /// must not re-render every signet on screen.
    @ObservationIgnored var logoCache: [String: (image: Image, pixels: Int)] = [:]
    /// Bank and broker logos by domain; the in-memory part of the same cache as `logoCache`.
    @ObservationIgnored var institutionLogoCache: [String: Image] = [:]
    /// One request per domain and vault: a request of a vault that was locked or switched meanwhile must
    /// neither be joined by the next session nor write into the cache.
    @ObservationIgnored var institutionLogoInflight: [String: (vault: Vault, task: Task<Image?, Never>)] = [:]

    // UI state
    var sidebarSelection: SidebarItem? = .allAccounts {
        willSet {
            // The account views and the category views each have their own list filters (#1469).
            switchFilterSet(to: newValue)
        }
        didSet {
            // Without a background load the column follows at once; otherwise when the load publishes.
            defer { if selectionLoadTask == nil { showSelection() } }
            if oldValue != sidebarSelection {
                oldValue.flatMap { sidebarRowSelections[$0] }?.isSelected = false
                sidebarSelection.flatMap { sidebarRowSelections[$0] }?.isSelected = true
                requestStreamTop()
                dropMultiSelection()
                // the next list belongs to this switch: `publish` keeps only what it still shows (#1808)
                viewSwitchPending = MainColumn(sidebarSelection) == .bookings
            }
            // Any other choice in the sidebar ends the merchant list (#495).
            if !appliesMerchantFocus { merchantFocus = nil; merchantFocusReturn = nil }
            listLimit = Self.defaultListLimit
            guard !resetsSelectionBeforeReloadAll else { return }
            // Geplant, Lastschriften, Belege and Vermögen show no booking list: loading it for
            // all accounts only replaced the list the column shows next (#1396).
            guard MainColumn(sidebarSelection) == .bookings else {
                if selectionLoadTask != nil { endSelectionLoad() }
                // No booking list here: a selection left over from the last list would stay in the
                // inspector, and its pending auto review would still run (#1808).
                if oldValue != sidebarSelection {
                    selectedBookingID = nil
                    #if os(iOS)
                    // the iPhone sheet would otherwise reopen with the next booking selected
                    showBookingSheet = false
                    #endif
                }
                // the recurring data and salary cycle follow the selection (all accounts here)
                refreshSalaryCycle()
                refreshRecurring()
                // The sidebar sums drop the account filter of a category view (#406) and take the period,
                // pay cycle or refresh a cancelled load would have brought (#1413).
                if categoriesAwaitRefresh || categoriesRequest != categorySumsRequest { reloadCategories() }
                return
            }
            reloadSelection(periodChanged: false)
            // the filters of another category or of the account views change what the sums count (#1469)
            if selectionLoadTask == nil { reloadCategorySums() }
        }
    }
    /// A sidebar switch to a booking list is under way and the list has not been published yet.
    @ObservationIgnored var viewSwitchPending = false
    /// The selection the booking column shows: `sidebarSelection` once its data is in, so a new
    /// title never stands over the old figures (#1396). Views read this; loads `sidebarSelection`.
    private(set) var shownSelection: SidebarItem? = .allAccounts {
        didSet {
            let column = MainColumn(shownSelection)
            #if os(iOS)
            // The detail sheet belongs to the list it was opened from (not a depot or Sachwerte view).
            if !Self.keepsDetailSheet(from: mainColumn, to: column, presentation: presentation) { showBookingSheet = false }
            #endif
            mainColumn = column
            showsOverview = shownSelection == .allAccounts
            showsNewBookings = shownSelection == .newBookings
            // „Neue Umsätze“ orders the stream by account card (`visibleBookings`)
            if (oldValue == .newBookings) != showsNewBookings { rebuildDayGroups() }
            refreshAccountMarkerVisibility()
        }
    }
    /// The kind of view the booking column shows; follows `shownSelection`. The split view
    /// and other window-level views read this instead of the selection: assigning an equal
    /// value does not notify, so a switch between accounts or categories leaves them alone
    /// (re-running them re-created and re-laid out every column of the window).
    private(set) var mainColumn: MainColumn = .bookings
    /// The column shows „Alle Konten“ / „Neue Umsätze“: flags instead of `shownSelection`, so a
    /// switch between categories leaves the views reading them alone.
    private(set) var showsOverview = true
    private(set) var showsNewBookings = false
    /// The period of the data the column shows: `period` once that data is in, so the header and the
    /// tile subtitles never name a period the list, chart and tiles do not show yet (#1413).
    private(set) var shownPeriod = PeriodSetting(.all)
    /// `period` with its custom dates, as the loads read it.
    var requestedPeriod: PeriodSetting { PeriodSetting(period, customFrom: customPeriodFrom, customTo: customPeriodTo) }
    /// The pay cycle behind the shown data (`salaryCycle` belongs to `sidebarSelection`, #1413).
    private(set) var shownSalaryCycle: SalaryCycle?
    /// The column now shows `sidebarSelection` in `period` (its data is in, or the placeholder stands in).
    func showSelection() {
        shownSelection = sidebarSelection
        shownPeriod = requestedPeriod
        shownSalaryCycle = salaryCycle
    }
    /// Per sidebar row: is it the selected one (`sidebarRowSelection(for:)`), kept in step by
    /// `sidebarSelection`.
    @ObservationIgnored var sidebarRowSelections: [SidebarItem: SidebarRowSelection] = [:]
    /// `sidebarSelection` for code that must not observe it (a row's first lookup of its flag):
    /// the macro's untracked backing store.
    var untrackedSidebarSelection: SidebarItem? { _sidebarSelection }
    /// Bumped when the booking stream should scroll back to its top for a new selection
    /// (`requestStreamTop`).
    var streamTopRequest = 0
    /// A background selection load still has to bring the stream to the top when it publishes.
    @ObservationIgnored var streamTopPending = false
    /// Set while a vault is adopted: `reloadAll()` follows at once, so the selection's own
    /// reload (the same queries again, on the main thread) is skipped.
    @ObservationIgnored var resetsSelectionBeforeReloadAll = false
    /// Set while a natural-language reading without a period selects its category: the category's
    /// default period must not replace the current one.
    @ObservationIgnored var keepsPeriodOnCategorySelection = false
    /// Selects "Alle Konten" for a vault that is just being shown; the caller reloads everything.
    func selectAllAccountsForReloadAll() {
        resetsSelectionBeforeReloadAll = true
        sidebarSelection = .allAccounts
        resetsSelectionBeforeReloadAll = false
    }
    /// Merchant whose bookings the list shows across all accounts and categories (#495);
    /// only the period still applies. Set by `focusMerchant(of:)`, ended by
    /// `leaveMerchantFocus()` or any sidebar selection.
    var merchantFocus: MerchantFocus?
    /// Sidebar selection and list filters to return to when the merchant list is left.
    @ObservationIgnored var merchantFocusReturn: MerchantFocusReturn?
    /// True while `focusMerchant` / `leaveMerchantFocus` set the sidebar selection themselves.
    @ObservationIgnored var appliesMerchantFocus = false
    /// Segmented control of the wealth view (shown in the toolbar instead of the booking scope).
    var assetClassificationVersion = 0
    var wealthScope: WealthScope = .all

    /// Categories that hold bookings of `scope` (nil = the filter shows every category); the sidebar
    /// lists only these while a filter is on, so no category is picked that leaves the list empty.
    var scopeCategoryIDs: Set<Int64>?
    @ObservationIgnored var scopeCategoryTask: Task<Void, Never>?

    var scope: BookingScope = .all {
        didSet {
            guard scope != oldValue else { return }
            // The previous filter's categories must not stay listed until the new set has loaded.
            if scopeCategoryIDs != nil { scopeCategoryIDs = nil }
            loadScopeCategories()
            listLimit = Self.defaultListLimit
            if scope == .investments, dashboardStale { loadDashboard() }
            // A selection still loading in the background has to pick up the new scope.
            reloadListInBackground()
        }
    }
    var period: Period = .all {
        didSet {
            if oldValue != period { requestStreamTop(); dropMultiSelection() }
            guard !suspendsPeriodReload else { return }
            persistCategorySet()
            periodDidChange()
        }
    }
    /// Start/end of the `.custom` period (ISO, inclusive); remembered across launches.
    var customPeriodFrom: String = AppDefaults.store.string(forKey: "period.customFrom") ?? AppModel.defaultCustomPeriod.from
    var customPeriodTo: String = AppDefaults.store.string(forKey: "period.customTo") ?? AppModel.defaultCustomPeriod.to
    /// Shows the start/end date dialog of the period filter.
    var showCustomPeriod = false
    /// Shows the tag filter popover of the stream header (#228).
    var showTagFilter = false

    /// Sidebar selection and period as set by UI controls: the new data loads in
    /// the background, so the control responds at once. Setting `sidebarSelection`
    /// or `period` directly loads synchronously (the data is there on return).
    var interactiveSidebarSelection: SidebarItem? {
        get { sidebarSelection }
        set { loadsSelectionInBackground = true; sidebarSelection = newValue; loadsSelectionInBackground = false }
    }
    /// Status / direction as set by the header menus (the list follows in the background).
    var interactiveStatusFilter: StatusFilter {
        get { statusFilter }
        set { loadingFilterInBackground { statusFilter = newValue } }
    }
    var interactiveDirectionFilter: BookingDirection {
        get { directionFilter }
        set { loadingFilterInBackground { directionFilter = newValue } }
    }
    var interactiveIncludeSubcategories: Bool {
        get { includeSubcategories }
        set { loadingFilterInBackground { includeSubcategories = newValue } }
    }
    /// Amount range as set by the header popover (the list follows in the background, #357).
    var interactiveAmountFilter: AmountFilter {
        get { amountFilter }
        set { loadingFilterInBackground { amountFilter = newValue } }
    }
    private func loadingFilterInBackground(_ change: () -> Void) {
        loadsFilterInBackground = true
        defer { loadsFilterInBackground = false }
        change()
    }
    var interactivePeriod: Period {
        get { period }
        set {
            loadsSelectionInBackground = true; period = newValue; loadsSelectionInBackground = false
            // The user's choice becomes the default of the selected category (#425).
            if case .category(let id)? = sidebarSelection { setCategoryPeriod(newValue, for: id) }
            rememberPeriod() // restored on the next launch (#840)
        }
    }
    /// Latest salary of the selected accounts; start of the `.sinceSalary` period.
    var salaryCycle: SalaryCycle? {
        // The column already shows the selection unless a load still holds its old data (#1413).
        didSet { if selectionLoadTask == nil || isLoadingSelection { shownSalaryCycle = salaryCycle } }
    }
    /// Recurring series of the selected accounts (GitHub #35).
    var recurring: [RecurringSeries] = [] {
        didSet { recurringByKey = Dictionary(grouping: recurring, by: \.baseKey) }
    }
    /// `recurring` by `baseKey`: every booking row asks `recurringSeries(for:)`,
    /// a lookup instead of a scan over all series.
    var recurringByKey: [String: [RecurringSeries]] = [:]
    /// Recurring bookings of the current month: booked vs. still due.
    var recurringMonth: RecurringMonthOverview?
    var showRecurringSheet = false
    /// Subscriptions (GitHub #1787): the marked series with their contract fields, and the manual entries.
    var subscriptionData = SubscriptionData()
    /// Bookings of the marked series by `seriesKey` (newest first), for the icon and the booking list.
    var subscriptionBookings: [String: [Booking]] = [:]
    @ObservationIgnored var subscriptionReloadTask: Task<Void, Never>?
    /// The subscription setting was read at least once; until then nothing is written over it.
    @ObservationIgnored var subscriptionDataLoaded = false
    /// Entries a reconcile moved to a new series key (old → new), so a pending inspector edit of the old key is not lost.
    @ObservationIgnored var movedSubscriptionKeys: [String: String] = [:]
    /// Accounts whose subscription bookings wait for the next reload (all of them when the flag is set).
    @ObservationIgnored var pendingSubscriptionReload: Set<Int64>?
    @ObservationIgnored var reloadsAllSubscriptionAccounts = false
    var showDuplicatesSheet = false
    /// Pairs offered in "Mögliche Doppel …" (bank booking vs. imported MoneyMoney row).
    var possibleDuplicates: [PossibleDuplicate] = []
    /// Vault the shown pairs were loaded from (actions refuse any other).
    var duplicatesPin: VaultPin?
    var duplicatesTask: Task<Void, Never>?
    var showAddBank = false
    /// Series hidden with "Nicht wiederkehrend" (can be shown again).
    var recurringHidden: [IgnoredRecurring] = []
    /// Booking whose custom recurrence dates are being edited.
    var customRecurringBooking: Booking?
    /// New / checked only; filtered in the core like the direction filter, so
    /// the count, the pages and the printout follow.
    var statusFilter: StatusFilter = .all {
        didSet {
            guard statusFilter != oldValue, !suspendsFilterReloads else { return }
            persistCategorySet()
            listLimit = Self.defaultListLimit
            reloadAfterFilterChange() // the sidebar sums follow the status (#621)
        }
    }

    /// Category scope for this session, shared across category selections.
    var includeSubcategories = true {
        didSet {
            guard includeSubcategories != oldValue, !suspendsFilterReloads,
                  case .category? = sidebarSelection else { return }
            listLimit = Self.defaultListLimit
            reloadAfterFilterChange()
        }
    }

    var showsSubcategoryFilter: Bool {
        if case .category? = shownSelection { return true }
        return false
    }

    private var excludesSubcategories: Bool {
        showsSubcategoryFilter && !includeSubcategories
    }

    /// Any list filter of the header row narrows the list.
    var hasActiveListFilters: Bool {
        statusFilter != .all || directionFilter != .all || tagFilter.isActive || amountFilter.isActive
            || !searchText.isEmpty || !categoryAccountIDs.isEmpty || excludesSubcategories
    }

    /// „Filter zurücksetzen“ (#840): clears every list filter with a single reload; the period stays.
    func resetListFilters(inBackground: Bool = false) {
        do {
            suspendsFilterReloads = true
            defer { suspendsFilterReloads = false }
            statusFilter = .all
            directionFilter = .all
            includeSubcategories = true
            clearTagFilter()
            amountFilter = AmountFilter()
            categoryAccountFilter = []
            searchText = ""
            searchTask?.cancel()
        }
        listLimit = Self.defaultListLimit
        persistCategorySet()
        if inBackground { loadingFilterInBackground(reloadAfterFilterChange) } else { reloadAfterFilterChange() }
    }
    /// Set while `resetListFilters` changes several filters: their own reloads are skipped.
    @ObservationIgnored var suspendsFilterReloads = false
    /// Set while a filter set swap changes `period`: the selection change that follows reloads.
    @ObservationIgnored var suspendsPeriodReload = false

    /// Label of the header filter menu: "Status: Alle" or the active filters.
    var filterTitle: String {
        guard directionFilter != .all else { return String(localized: "Status: \(statusFilter.title)") }
        let kind = directionFilter == .income ? String(localized: "Einnahmen") : String(localized: "Ausgaben")
        return statusFilter == .all ? kind : "\(statusFilter.title) · \(kind)"
    }

    /// Filled icon while any filter is active.
    var filterSymbol: String {
        statusFilter == .all && directionFilter == .all && !excludesSubcategories
            ? "line.3.horizontal.decrease" : "line.3.horizontal.decrease.circle.fill"
    }
    /// Income / expenses only (GitHub #53); filtered in the core, so totals and CSV follow.
    var directionFilter: BookingDirection = .all {
        didSet {
            guard directionFilter != oldValue, !suspendsFilterReloads else { return }
            persistCategorySet()
            listLimit = Self.defaultListLimit
            reloadAfterFilterChange() // the sidebar sums follow the direction (#621)
        }
    }
    /// Tag filter of the booking list (#228, `AppModel+Tags`); kept while the app runs,
    /// across sidebar selections, like the status filter. Not in „Neue Umsätze“.
    var tagFilter = BookingTagFilter() {
        didSet {
            guard tagFilter != oldValue, !suspendsFilterReloads else { return }
            persistCategorySet()
            listLimit = Self.defaultListLimit
            reloadBookings()
            reloadCategorySums() // the sums follow the tags when the filter applies to them (#1469)
        }
    }
    /// Only bookings within this absolute amount range (#357); filtered in the core, so the
    /// count, pages and exports follow. Kept while the app runs, like the other list filters.
    var amountFilter = AmountFilter() {
        didSet {
            guard amountFilter != oldValue, !suspendsFilterReloads else { return }
            persistCategorySet()
            listLimit = Self.defaultListLimit
            reloadAfterFilterChange()
        }
    }
    /// Accounts whose bookings the booking list shows in the category views („Ohne Kategorie“ and
    /// a category, GitHub #406), in „Alle Konten“, account groups and „Neue Umsätze“ (#357);
    /// empty = all accounts. Kept while the app runs.
    var categoryAccountFilter: Set<Int64> = [] {
        didSet {
            guard categoryAccountFilter != oldValue, Self.offersAccountFilter(sidebarSelection), !suspendsFilterReloads else { return }
            persistCategorySet()
            listLimit = Self.defaultListLimit
            reloadSelection(periodChanged: true) // also the sidebar sums (#621)
        }
    }
    /// What the user typed into the search field; never rewritten by the natural-language search.
    var searchText: String = "" {
        didSet {
            // Typing on or clearing the field ends the natural reading of the previous phrase.
            if let natural = naturalSearch, natural.query != searchText { revertNaturalSearch() }
            if !suspendsFilterReloads { scheduleSearch() }
        }
    }
    /// The natural-language reading of `searchText` the list uses (`effectiveSearchText`, filters);
    /// nil = the typed text is searched literally. Only the search code in `AppModel+Selection` sets it.
    var naturalSearch: NaturalSearchOverride?
    /// Whether a typed phrase is read as natural language (Einstellungen › Allgemein); tests inject it.
    /// A phrase the user wants searched literally (chip „wörtlich suchen“); not read as natural language again.
    @ObservationIgnored var literalSearchQuery: String?
    @ObservationIgnored var naturalSearchEnabled: () -> Bool = { NaturalSearch.isEnabled }
    /// Filters the accounts section of the sidebar (name, owner, IBAN / account number).
    var sidebarAccountSearch: String = ""
    var selectedBookingID: Booking.ID? {
        didSet {
            if stickyBooking?.id != selectedBookingID { stickyBooking = nil }
            // a newer selection (click, arrow keys) supersedes a pending ⌘A (#1696)
            if selectedBookingID != oldValue { isSelectingAllBookings = false; selectAllAfterReload = false; pendingEndMove = false }
            if let id = lingeringBookingID, id != selectedBookingID {
                lingeringBookingID = nil
                bookings.removeAll { $0.id == id }
            }
            Perf.signposter.emitEvent("selectBooking")
            // A plain selection (click, arrow keys, jumps) replaces a multiple one.
            if let id = selectedBookingID {
                if !selectedBookingIDs.contains(id) { selectedBookingIDs = [id] }
            } else if !selectedBookingIDs.isEmpty {
                selectedBookingIDs = []
            }
            // Cached per merchant; reloadMerchantStats() would drop the cache on every click.
            loadMerchantStats()
            if selectedBookingID != oldValue {
                // The balance chart's marker follows the selected booking (#593). Set here, it
                // lands in the selection's own update; set by the list's `onChange` afterwards,
                // it cost the whole window one more pass (after every click, arrow key and load).
                if let day = selectedBooking?.bookingDate, scrollFocusDay != day { scrollFocusDay = day }
                loadCategorySuggestion()
                scheduleAutoReview()
            }
        }
    }
    /// Bumped when a keyboard move keeps the selected row (Pos1 on the first row, Ende/Bild↓ on
    /// the last): `selectedBookingID` does not change then, so `SelectionScroller` scrolls on this.
    var keyboardScrollToken = 0
    /// Booking the last keyboard move selected; consumed by `SelectionScroller`.
    @ObservationIgnored var keyboardSelectedBookingID: Booking.ID?
    var autoReviewDelay: AutoReviewDelay = .stored {
        didSet {
            AppDefaults.store.set(autoReviewDelay.rawValue, forKey: AutoReviewDelay.defaultsKey)
            #if os(macOS)
            if autoReviewDelay == .onAccountSwitch {
                autoReviewTask?.cancel()
                autoReviewTask = nil
            }
            #endif
        }    }
    @ObservationIgnored var autoReviewTask: Task<Void, Never>?

    /// All selected bookings (⌘-click adds/removes, ⇧-click selects a range,
    /// ⌘A all visible). `selectedBookingID` is the one shown in the inspector.
    var selectedBookingIDs: Set<Booking.ID> = [] {
        // a newer selection (also a ⌘-click) supersedes a pending ⌘A (#1696)
        didSet {
            guard selectedBookingIDs != oldValue else { return }
            if isSelectingAllBookings { isSelectingAllBookings = false }
            if selectAllAfterReload { selectAllAfterReload = false }
        }
    }

    /// A booking that left the filtered list because the user just edited it
    /// (e.g. "kein Gehalt" in the salary period). It stays selected and visible
    /// in the inspector until the user selects something else, like in Mail.
    var stickyBooking: Booking?
    /// The sticky booking was checked while selected in a list of new
    /// bookings: its row stays in place (shown as checked) until the user
    /// selects something else, instead of vanishing under the cursor.
    var lingeringBookingID: Booking.ID?
    /// The lingering row was put back into a list whose filter it no longer matches:
    /// it does not count towards the loaded pages (offset of the next page, ⌘A).
    @ObservationIgnored var lingeringRowOutsideFilter = false
    /// iOS: set by a tap on a row (booking, planned payment, mandate), presents the detail
    /// sheet when the window has no room for the detail column; cleared when the column changes,
    /// a depot or Sachwerte account is shown, or an editor opens from the sheet.
    var showBookingSheet = false
    var collapsedGroups: Set<Int64> = Set(AppDefaults.store.array(forKey: "sidebar.collapsedKindGroups") as? [Int64] ?? []) {
        didSet { AppDefaults.store.set(Array(collapsedGroups), forKey: "sidebar.collapsedKindGroups") }
    }
    /// „Alle Konten“ (the sidebar's root row) folded away with every group.
    var allAccountsCollapsed: Bool = AppDefaults.store.bool(forKey: AppModel.allAccountsCollapsedKey) {
        didSet { AppDefaults.store.set(allAccountsCollapsed, forKey: AppModel.allAccountsCollapsedKey) }
    }
    /// „Filter auch in den Kategorien anwenden“ (#1469): in „Alle Konten“, groups, banks and single accounts the
    /// list filters (status, type, amount, tags, accounts) also narrow the sidebar's category sums, except those of
    /// pinned categories (they count by their own). Off by default.
    var categorySumsFollowAccountFilter: Bool = AppDefaults.store.bool(forKey: AppModel.categorySumsFollowAccountFilterKey) {
        didSet {
            guard categorySumsFollowAccountFilter != oldValue else { return }
            AppDefaults.store.set(categorySumsFollowAccountFilter, forKey: AppModel.categorySumsFollowAccountFilterKey)
            reloadCategorySums()
        }
    }
    /// Categories whose filters are pinned to them (#1469, keys as `categoryFilterKey`): they keep individual filters;
    /// every other category shares the global ones.
    var pinnedCategoryKeys: Set<String> = Set(AppDefaults.store.stringArray(forKey: AppModel.pinnedCategoryKeysKey) ?? []) {
        didSet { AppDefaults.store.set(pinnedCategoryKeys.sorted(), forKey: AppModel.pinnedCategoryKeysKey) }
    }
    /// The filters all unpinned categories share, while the category views are shown; reset when an account view is
    /// chosen (#1469). The shown category's live ones are in `currentFilterSet`.
    @ObservationIgnored var globalCategoryFilters = ListFilterSet()
    /// While a category view is shown: the filters of the account views, which come back when one is chosen again.
    var parkedAccountFilters = ListFilterSet()
    /// The individual filters of the pinned categories, saved (#1469).
    @ObservationIgnored var categorySets: [String: ListFilterSet] = AppModel.loadCategorySets()
    /// The sidebar's category tree, „Ohne Kategorie“ included, folded away under its header.
    var categoriesCollapsed: Bool = AppDefaults.store.bool(forKey: "sidebar.categoriesCollapsed") {
        didSet { AppDefaults.store.set(categoriesCollapsed, forKey: "sidebar.categoriesCollapsed") }
    }
    var collapsedUserGroups: Set<String> = Set(AppDefaults.store.stringArray(forKey: "sidebar.collapsedUserGroups") ?? []) {
        didSet { AppDefaults.store.set(Array(collapsedUserGroups), forKey: "sidebar.collapsedUserGroups") }
    }
    var collapsedBankGroups: Set<String> = Set(AppDefaults.store.stringArray(forKey: "sidebar.collapsedBankGroups") ?? []) {
        didSet { AppDefaults.store.set(Array(collapsedBankGroups), forKey: "sidebar.collapsedBankGroups") }
    }
    /// Archived accounts stay in their group; this hides their sidebar rows.
    var showArchivedAccounts: Bool = AppDefaults.store.object(forKey: "sidebar.showArchived") as? Bool ?? true {
        didSet { AppDefaults.store.set(showArchivedAccounts, forKey: "sidebar.showArchived") }
    }
    /// Explicit per-device choice; `nil` = "Nach Gruppe" once groups exist.
    var accountViewChoice: AccountSidebarMode? = AppDefaults.store.string(forKey: "sidebar.accountView").flatMap(AccountSidebarMode.init) {
        didSet { AppDefaults.store.set(accountViewChoice?.rawValue, forKey: "sidebar.accountView") }
    }
    /// Settings tab on screen (set to `.groups` by "Gruppen bearbeiten …").
    var settingsTab: SettingsTab = .general
    /// macOS: the main window opens Settings when this is set (see `openSettings(_:)`).
    var settingsRequested = false
    /// "Gruppen bearbeiten …": the account-group editor sheet (list, details, accounts).
    var showGroupManager = false
    /// Konten › Tags verwalten … (⇧⌘T) and the tag card's „Verwalten …“: the tag sheet (#228).
    var showTagManager = false
    /// The tag sheet's unsaved names, colours and order.
    var tagDraft = TagDraft()
    /// (demo, `--demo-settings banks:edit|banks:add`) sheet the bank settings open on appear.
    var demoSettingsSheet: String?
    /// The one group dialog on screen (new / rename / delete / move account).
    var groupDialog: GroupDialog?
    /// The account whose Startsaldo sheet is open (#212).
    var openingBalanceRequest: OpeningBalanceRequest?
    /// The account / group whose "Symbol & Farbe" popover is open.
    var iconColorTarget: IconColorTarget?
    /// The "new category" name prompt on screen (sidebar, menu bar, ⌘K).
    var newCategoryRequest: NewCategoryRequest?
    /// "Belege & Postbox" filtered to one account (#172); nil = all accounts,
    /// `documentsWithoutAccount` = documents without an account (e.g. Postbox, #838).
    var documentsScope: DocumentsScope = .all
    var documentsAccountFilter: Int64?
    /// "Belege & Postbox" filtered to one bank connection (#1042); nil = all, `documentsWithoutAccount` =
    /// documents without an account (they have no bank connection). Set it with `selectDocumentsConnection`.
    var documentsConnectionFilter: Int64?
    static let documentsWithoutAccount: Int64 = -1
    /// „Geplant“ (#240): payments with a bank order, the filters and a reload
    /// marker (set by everything that can change them: transfers, syncs).
    var plannedPayments: [PlannedPayment] = []
    /// `plannedPayments` grouped by month, computed once per reload (not per redraw).
    var plannedMonths: [PlannedMonth] = []
    var plannedTotals = PlannedTotals(count: 0, outgoingCents: 0, incomingCents: 0)
    var plannedAccountFilter: Int64?
    var plannedHorizon: PlannedHorizon = .days90
    var plannedVersion = 0 { didSet { refreshSidebarCounts() } }
    /// Sidebar badges: scheduled payments / active mandates over all accounts (SQL counts).
    var plannedCount = 0
    var mandateCount = 0
    /// Unread documents (badge of „Belege & Postbox“), a partial-index COUNT.
    var unseenDocumentCount = 0
    /// Counts the sidebar badge reads: an older read that finishes late must not overwrite a newer one.
    @ObservationIgnored var sidebarCountsGeneration = 0
    var selectedPlannedID: String?
    /// The subscription shown in the inspector (GitHub #1787), `SubscriptionItem.id`.
    var selectedSubscriptionID: String?
    /// „Lastschriften“ (#143): mandates of the creditor account shown.
    var mandates: [Mandate] = []
    var mandateAccountID: Int64?
    var selectedMandateID: Int64?
    var mandateDraft: MandateDraft?
    var mandateError: String?
    var mandateNote: String?
    var mandatesVersion = 0 { didSet { refreshSidebarCounts() } }
    var creditorID = ""
    var suggestedCreditorID = ""
    var collectionLines: [CollectionLine] = []
    var showCollectionSheet = false
    /// Returned collections (Rücklastschriften) not yet marked as seen, and the bookings of the selected mandate (#143).
    var openMandateReturns: [MandateBooking] = []
    var mandateBookings: [MandateBooking] = []
    /// Direct debit submission via FinTS (#143): the running job and whether the active session is one.
    var debitRun: DebitRun?
    var activeTransferIsDebit = false
    var collectionFiles: [DebitFile] = []
    var mandateExport = CSVFileDocument(data: Data())
    var showMandateExport = false
    /// Sidebar categories whose sub-categories are shown, kept across launches (#633).
    /// Category ids are per vault, so the demo vault keeps its own set (swapped
    /// in by `demoActive`). Deleted categories are only soft-deleted, so a stale
    /// id never opens another category of the same vault.
    var expandedCategories = AppModel.storedExpandedCategories(demo: false) {
        didSet { AppDefaults.store.set(Array(expandedCategories), forKey: Self.expandedCategoriesKey(demo: demoActive)) }
    }
    var showRuleEditor = false {
        didSet { if showRuleEditor, rulesStale { reloadRules() } }
    }
    /// Rule match counts / investment dashboard are out of date (category change);
    /// reloaded when the rule editor opens or the Investments scope is shown.
    @ObservationIgnored var rulesStale = false
    @ObservationIgnored var dashboardStale = false
    var ruleDraft: Rule?
    #if os(macOS)
    // Opening commands also raise an editor that is already open.
    var ruleEditorRequest = 0
    #endif
    /// iOS: Einstellungen as a sheet over the main view (macOS opens its own window, `openSettings`).
    var showSettings = false
    /// A sync started in the Einstellungen sheet, run once the sheet is gone (#1831).
    @ObservationIgnored var afterSettingsDismiss: (@MainActor () -> Void)?
    var showCommandPalette = false
    /// macOS: the "Problem melden" window is open. Greys out its menu item
    /// (a second report would silently discard the markings of this one).
    var isReportOpen = false
    /// Set while the bug report takes its screenshot (#301): the main window
    /// draws `.sensitive()` content as placeholders.
    var reportRedaction: ReportRedaction = [] {
        // dialogs read it there: a sheet does not reliably get the main window's environment
        didSet { ReportRedactionState.shared.current = reportRedaction }
    }
    /// "Andere Ansicht aufnehmen" (#384, iOS): the report is closed and the
    /// main view shows a floating capture button until the user picks a view.
    /// Non-nil while picking, with the report's choices for the report it
    /// opens. Ended by that report, or by locking (no bar after the next unlock).
    var reportPick: BugReport.Options? {
        didSet {
            #if os(iOS)
            if (oldValue == nil) != (reportPick == nil) { ReportPickOverlay.sync(model: self) }
            #endif
        }
    }
    /// The balance chart has keyboard focus (Return there jumps to its day,
    /// instead of editing the selected booking's note).
    @ObservationIgnored var chartHasKeyboardFocus = false
    /// The sidebar has keyboard focus (macOS): a list that appears because of a sidebar
    /// selection then leaves it there, so ↑/↓ go on through the sidebar (#1779).
    @ObservationIgnored var sidebarHasKeyboardFocus = false
    /// A list in the main column may take the keyboard focus when it appears.
    var listMayTakeFocusOnAppear: Bool { options.screenshotPath == nil && !sidebarHasKeyboardFocus }
    /// Run after the command palette sheet has been dismissed (opens the next sheet).
    @ObservationIgnored var afterPaletteDismiss: (@MainActor () -> Void)?
    var showCategorizer = false
    /// Booking whose inspector note field should take focus (double-click / Return in the list).
    /// Carries the id because the NoteCard is recreated per booking and claims it on appear.
    var pendingNoteFocus: Booking.ID?
    /// Booking whose tag field (inspector) should take the focus once shown (#228).
    var pendingTagFocus: Booking.ID?
    /// Bumped to hand keyboard focus back to the booking list (e.g. Esc in the note field).
    var focusListToken = 0
    var showMoneyMoneyImport = false
    /// (demo, `--demo-sheet moneymoney`) canned preview so the sheet can be shown without a file.
    var demoImportPreview: MoneyMoneyImportPreview?
    /// (demo, `--demo-sheet moneymoney-db`) canned database preview with invented data.
    var demoDbPreview: MoneyMoneyDbPreview?
    /// (demo, `--demo-sheet add-bank[:search:<text> | :bank:<name>[:setup]]`)
    /// opens "Bank hinzufügen" on that step, for PR screenshots.
    var demoAddBank: String?
    /// Period of the first fetch chosen in "Bank hinzufügen" (#1043), as `sync.days_back`
    /// stores it; nil = the setting, which the core marks a new login with anyway.
    var newLoginHistory: String?
    var pendingLogin: PendingLogin?
    var setupRequest: SetupRequest?
    /// Trade Republic in-app browser login (WKWebView).
    /// Not opened while the banking policy blocks this login (security lock).
    var webLoginConnection: BankConnection? {
        didSet {
            if let c = webLoginConnection, let gate = bankingGate(for: c) {
                // a portal login of "Alle Konten abrufen" whose sheet never opens: skipped,
                // the batch goes on (no sheet, so no onDismiss would continue it)
                let inBatch = portalBatchConnectionID == c.id
                if inBatch { portalBatchConnectionID = nil }
                webLoginConnection = nil
                if inBatch { skipPortalInSyncBatch(c) } else { showError(gate.title, gate.detail) }
                return
            }
            // a portal login of "Alle Konten abrufen" closed: on with the next login once
            // its sheet is gone (RootView's onDismiss), so the next window is not opened
            // while this one is still being dismissed
            if webLoginConnection == nil, let id = portalBatchConnectionID, let closed = oldValue, closed.id == id {
                portalBatchConnectionID = nil
                let generation = syncBatchGeneration
                let openedAt = portalBatchOpenedAt
                afterWebLoginDismiss = { [weak self] in
                    self?.continueSyncBatchAfterPortal(generation: generation, connection: closed, openedAt: openedAt)
                }
            }
            if webLoginConnection == nil, let closed = oldValue { webLoginClosedInSyncRun(closed) }
        }
    }
    /// The portal login "Alle Konten abrufen" opened and waits for (`webLoginConnection`).
    var portalBatchConnectionID: Int64?
    /// When that window opened (Unix seconds): a login not fetched since then was closed
    /// without an import and is named as skipped.
    @ObservationIgnored var portalBatchOpenedAt: Int64 = 0
    /// Run after the browser login sheet has been dismissed (goes on with "Alle Konten abrufen").
    @ObservationIgnored var afterWebLoginDismiss: (@MainActor () -> Void)?
    /// Bumped whenever a sync batch starts or ends: a continuation scheduled for an
    /// earlier batch must not resume a later one.
    @ObservationIgnored var syncBatchGeneration = 0
    /// Connector key per login (`fints:<BLZ>`, …) for the banking policy.
    var connectionKeys: [Int64: String] = [:]
    /// Showing the throw-away demo vault (also when the own vault is still empty).
    /// The external analysis never serves while the demo is shown (#136).
    var demoActive = false {
        didSet {
            guard oldValue != demoActive else { return }
            expandedCategories = Self.storedExpandedCategories(demo: demoActive)
            reconcileLocalApiServer()
        }
    }
    /// Where the own Enable Banking application is shared between devices.
    @ObservationIgnored var enableBankingKeyStore: EnableBankingKeyStore = KeychainEnableBankingKeyStore()
    /// Taken over from another device; shown once unless the user turned it off.
    var enableBankingAdoptNotice: EnableBankingAdoptNotice?
    /// Where the bank logins' own applications are shared between devices (#962).
    @ObservationIgnored var enableBankingLoginStore: EnableBankingLoginStore = KeychainEnableBankingLoginStore()
    /// Logins that took over an application from another device; shown once unless turned off.
    var enableBankingLoginNotice: EnableBankingLoginNotice?
    /// The running sync of the logins' applications; the next one waits for it (#962).
    @ObservationIgnored var enableBankingLoginTask: Task<Void, Never>?
    /// Logins whose application was changed here and on another device (#962).
    /// Observed: the bank login sheet enables "Speichern" for them.
    var enableBankingLoginConflicts: Set<Int64> = []
    /// Closed on lock/reset so no running upload writes after it (#962).
    @ObservationIgnored var enableBankingUploadGate = EnableBankingUploadGate()
    /// The personal vault while demo data is shown (nil if never unlocked).
    private(set) var ownVault: Vault? {
        didSet { if oldValue !== ownVault { reconcileLocalApiServer() } }
    }
    /// Socket of the read-only interface for external analysis (#136) and the
    /// vault it serves, see AppModel+LocalApi.
    var localApi: RunningLocalApi?
    /// Why the socket did not start (shown in Einstellungen › Analyse); nil = no error.
    var localApiStartError: String?
    /// What is shared, as stored after the newest settings call (a pending
    /// switch shows at once); nil while nothing may be served.
    var localApiScope: ShareScope?
    /// The key just created, until the settings pane closes, the vault locks or
    /// another key replaces it; never stored.
    var localApiNewToken: String?
    /// The last queued settings/token call: they run one after another (AppModel+LocalApi).
    @ObservationIgnored var localApiQueue: Task<Void, Never>?
    /// Counts queued jobs: only the newest one publishes the whole scope.
    @ObservationIgnored var localApiJobs = 0
    /// The vault a reload after edits through the local API is scheduled for (AppModel+LocalApi).
    @ObservationIgnored var localApiReloadPending: ObjectIdentifier?
    var activeChallenge: ActiveChallenge?
    var payeeCheck: PendingPayeeCheck?
    var syncingConnectionID: Int64? { didSet { if syncingConnectionID == nil { resumePaymentLink() } } }
    /// The one account the running sync of `syncingConnectionID` covers
    /// ("<Konto> abrufen", statements), nil for the whole login. Set with it by
    /// `startSync`; read only through `isSyncing(_:)` (#1572).
    var syncingAccountID: Int64?
    /// `vaultRevision` when the running sync started: a result from another vault must not
    /// write this vault's per-connection state (`historyIncomplete`, #1660).
    @ObservationIgnored var syncVaultRevision = 0
    /// Any assignment other than `showToast` marks the text as unchecked again.
    var toast: String? { didSet { toastHiding = nil } }
    /// Names inside `toast` to mask while personal data is hidden; nil = not checked,
    /// the whole toast is hidden then (`ToastText`, #1998).
    var toastHiding: [String]?
    /// Text of the error alert. Clearing it also clears title and retry.
    var errorMessage: String? {
        didSet {
            guard errorMessage == nil else { return }
            let onClose = errorOnClose
            errorTitle = nil; errorRetry = nil; errorAlternatives = []
            errorCloseTitle = nil; errorOnClose = nil
            onClose?()
        }
    }
    /// Title of the closing button (nil = "OK").
    var errorCloseTitle: String?
    /// Runs when the alert is closed with that button (not with retry or an alternative):
    /// "Alle abrufen" goes on with the next login only once the error was closed (#1041).
    @ObservationIgnored var errorOnClose: (@MainActor () -> Void)?
    /// Alert title naming what failed (HIG: specific, not "something went wrong").
    var errorTitle: String?
    /// Optional "Erneut versuchen" action of the error alert.
    @ObservationIgnored var errorRetry: (@MainActor () -> Void)?
    /// Extra actions of the error alert after the bank rejected the FinTS registration in use:
    /// replace the own one, or switch to the other one.
    @ObservationIgnored var errorAlternatives: [(title: String, action: @MainActor () -> Void)] = []

    // MARK: FinTS product registration (GiroCrab's own vs. the user's)
    /// This build carries GiroCrab's own registration (release builds only).
    let fintsBuiltinAvailable = fintsBuiltinProductIdAvailable()
    /// Stored choice: "builtin", "own" or "" (not decided yet).
    var fintsProductIDMode = ""
    /// Registration that would be sent now: "builtin", "own" or "" (none).
    var fintsProductIDSource = ""
    /// Existing user with their own ID after an upgrade: ask once which to use.
    var offerProductIDChoice = false
    /// Settings should put the cursor into the field for the own registration.
    var focusOwnProductID = false

    /// Error alert with a specific title and, where it helps, a retry action.
    func showError(_ title: String, _ message: String, retry: (@MainActor () -> Void)? = nil) {
        errorMessage = message
        errorTitle = title
        errorRetry = retry
    }

    var activeSession: SyncSession?
    @ObservationIgnored var pendingPsd2Enrollment: EnableBankingEnrollment?
    var activeTransfer: TransferSession? {
        // the frozen order data belongs to one session: a new one, the end, a cancel or the lock clears it
        didSet {
            if activeTransfer !== oldValue { activeTransferComparison = nil }
            if activeTransfer == nil { resumePaymentLink() }
        }
    }
    /// Recipient IBAN and amount of the single transfer as handed to the bank (#949), frozen when it
    /// starts: the TAN card never follows later edits of `transferDraft`. Nil for batch, standing order, debit.
    var activeTransferComparison: TanComparison?
    // A transfer link waits while a form is open, also on its result step (`pendingPaymentLink`).
    var showTransferSheet = false { didSet { if !showTransferSheet { resumePaymentLink() } } }
    /// Batch transfer (#240): sheet, the rows being edited, and whether the running session is one.
    var showBatchSheet = false { didSet { if !showBatchSheet { resumePaymentLink() } } }
    var batchDraft = BatchDraft()
    var activeTransferIsBatch = false
    /// Standing orders (#496): sheet, the order being edited, the bank's orders, and whether the running session is one.
    var showStandingSheet = false { didSet { if !showStandingSheet { resumePaymentLink() } } }
    var standingDraft = StandingDraft()
    /// Changes whenever the sheet opens or closes: a result that arrives later (invoice import) checks it.
    var standingDraftToken = UUID()
    var standingOrders: [StandingOrderInfo] = []
    /// What the bank of the order being edited allows (nil = unknown, the form offers everything).
    var standingLimits: StandingOrderLimits?
    var activeTransferIsStanding = false
    /// Set when the bank's answer to a standing-order request was unclear (alert text).
    var standingUnknown: String?
    /// Bumped whenever a sync wrote a row to the Abrufprotokoll (#238); the log window reloads on it.
    var syncLogVersion = 0
    /// Connections whose last sync read only part of the history (the next sync continues it).
    var historyIncomplete: [Int64: HistoryProgress] = [:]
    /// Unified booking export (PDF / CSV / XML).
    var showExportSheet = false
    var exportFile = ExportFileDocument(data: Data())
    var showExportExporter = false
    var exportContentType: UTType = .pdf
    var exportFilename = "Buchungen.pdf"
    /// When set, the export sheet defaults to these booking ids (context menu).
    var exportBookingIDs: Set<Int64>?
    var exportPreferSelection = false
    /// Print dialog (GitHub #53).
    var showPrintSheet = false
    var transferDraft = TransferDraft()
    /// A `girocrab://transfer` link that came while the form could not open (vault locked,
    /// accounts still loading, a sync running): shown once that is over (`presentPendingPaymentLink`).
    var pendingPaymentLink: ParsedPayment?
    /// The open vault's accounts have been loaded once (`applyAccountGroups`): an empty list then
    /// means no accounts, not "not loaded yet". Reset with the vault (`releaseVaultState`, `useVault`,
    /// `adoptDemoVault`, `openDemoVault`).
    @ObservationIgnored var accountsLoaded = false
    /// A transfer form is being swapped for the batch form or back: closing the one must not let a
    /// waiting link take the form before the other opens (`switchToBatchTransfer`, `switchToSingleTransfer`).
    @ObservationIgnored var transferKindSwitching = false
    /// Opt-in clipboard check (#663): pasteboard `changeCount` last looked at, so the same
    /// content is offered once. Never the content itself; in memory only.
    var clipboardChangeCountHandled: Int?
    var transferError: String?
    /// Instant was not possible and nothing was sent: why (shown in the
    /// transfer sheet with a "send as regular transfer" button).
    var transferInstantDeclined: String?
    /// The order reached the bank but its result is unclear.
    var transferUnknown: TransferUnknownNotice?
    /// The user cancelled, but the bank did not confirm it (re-check or retry).
    var transferCancelNotice: UnconfirmedTransferCancel?
    /// Split bookings that are to get a category (#1662): RootView asks before their split goes.
    var splitCategoryRequest: SplitCategoryRequest?
    /// The booking whose SplitSheet is open; closing it drops the preset share.
    var splitBooking: Booking? { didSet { if splitBooking == nil { splitPresetPercent = nil } } }
    /// Share of the booking the sheet puts into the second part (#1663, row menu `SplitMath.shares`).
    var splitPresetPercent: Int64?
    var refundPickerBooking: Booking?
    var refundUndo: RefundUndo?
    weak var refundUndoHistoryStep: RefundHistoryStep?
    var refundBusy = false
    var refundHistoryTask: Task<Void, Never>?
    var refundHistoryPending = 0
    var refundRevision = 0
    /// Einstellungen › Allgemein › Auswertungen „Erstattungen mit der Ursprungsbuchung verrechnen“ (#714):
    /// linked refunds are netted against their originals in every statistic; bookings stay as they are.
    var netRefundsInStats = false
    /// Bumped by every toggle of `netRefundsInStats`: only the newest write publishes its result.
    var netRefundsWriteGeneration = 0
    var transferBusy = false
    var syncQueue: [BankConnection] = []
    /// "Alle abrufen" over several logins: every login with its status. Non-nil keeps the
    /// sync window (`SyncRunSheet`) open, also after the run until the user closes it.
    var syncRun: SyncRun?
    /// What a failed login of the run offers besides "Erneut versuchen" (another FinTS
    /// registration …). Shown once the run is over; using one closes the window first.
    @ObservationIgnored var syncRunActions: [Int64: [(title: String, action: @MainActor () -> Void)]] = [:]
    /// Bookings a browser window of the run imported itself (FNZ), counted when it closes.
    @ObservationIgnored var syncRunBrowserImports: [Int64: Int] = [:]
    /// Bumped by every sync start, cancel, skip and lock: a deferred step of
    /// an older one (e.g. the end of "Überspringen") checks it before acting.
    @ObservationIgnored var syncGeneration = 0
    /// Security lock for bank connections; tests swap in their own instance.
    @ObservationIgnored var bankingPolicy: BankingPolicy = .shared
    /// Scheduled PSD2 sync loop (see PSD2Consent.swift).
    @ObservationIgnored var autoSyncTask: Task<Void, Never>?
    /// The running sync was started by the schedule: no login prompts, no error dialogs.
    var quietSyncConnectionID: Int64?
    /// What the last scheduled fetch did, for the menu bar popover (GitHub #546).
    var autoSyncStatus = AutoSyncStatus()
    private(set) var scheduledBankSyncPaused = false
    var pollTask: Task<Void, Never>?
    var searchTask: Task<Void, Never>?
    var scopeLoadTask: Task<Void, Never>?
    @ObservationIgnored var selectionLoadTask: Task<Void, Never>?
    /// A selection load has run longer than `selectionPlaceholderDelay`: list and chart are
    /// empty and show the loading placeholder until it publishes.
    var isLoadingSelection = false
    /// Counts the ends of selection loads. `selectionLoadTask` is not observed, and a load that finishes
    /// before the placeholder shows never changes `isLoadingSelection`: a view asking `selectionSettled`
    /// would stay on its loading state. Reading this makes the answer observable.
    var selectionLoadStamp = 0
    /// Grace period before a running selection load clears the previous data. Loads that
    /// finish sooner (most) swap list, chart and tiles in one step: no empty flash.
    /// Slower ones never leave the old figures under the new title for longer than this.
    @ObservationIgnored var selectionPlaceholderDelay: Duration = .milliseconds(200)
    @ObservationIgnored var selectionPlaceholderTask: Task<Void, Never>?
    @ObservationIgnored var loadsSelectionInBackground = false
    /// Set while a header control changes status / direction: the list loads in the background.
    @ObservationIgnored var loadsFilterInBackground = false
    @ObservationIgnored var merchantStatsTask: Task<Void, Never>?
    @ObservationIgnored var merchantStatsCache: [String: MerchantStats] = [:]
    /// Merchant whose history `merchantStats` currently shows.
    @ObservationIgnored var merchantStatsKey: String?
    @ObservationIgnored var categorySuggestionTask: Task<Void, Never>?
    @ObservationIgnored var listSuggestionsTask: Task<Void, Never>?

    // MARK: State used by AppModel+Loading.swift

    @ObservationIgnored var dashboardTask: Task<Void, Never>?
    /// How many bookings a full reload fetches: one page, or as many as are loaded.
    var listLimit: UInt32 = AppModel.defaultListLimit
    /// Size of the pages appended while scrolling (tests use small pages).
    var appendPageSize: UInt32 = AppModel.defaultListLimit
    /// The next page is being fetched in the background.
    var isLoadingMoreBookings = false
    /// ⌘A is loading the rest of the list before it selects everything (#1696).
    var isSelectingAllBookings = false
    /// ⌘A came while a new list was on its way (edit, search, scope): it runs on that list
    /// once it is published, not on the rows of the previous one (#1696).
    var selectAllAfterReload = false
    /// Ende waits for the rest of the list (`moveSelectionToEnd`); a newer selection cancels its
    /// final move, also one that comes back to the same row (#2372).
    @ObservationIgnored var pendingEndMove = false
    /// The filter the list on screen was loaded with: further pages continue that list,
    /// even when `listFilter` already describes the next one (#1696).
    @ObservationIgnored var shownListFilter: BookingFilter?
    @ObservationIgnored var loadMoreTask: Task<Void, Never>?
    /// Bumped by every full reload of the list; a page requested before is dropped.
    @ObservationIgnored var listGeneration = 0
    /// Day card the stream should scroll to (set by a click in the balance chart);
    /// a fresh token per click, so clicking the same day again scrolls again.
    var scrollToDay: DayJump?
    /// Day (`yyyy-MM-dd`) at the top edge of the booking stream while scrolling; the balance
    /// chart moves its marker there (#593). nil = the stream is at the top or not scrolled yet.
    var scrollFocusDay: String? { didSet { updateStreamHighlight() } }
    /// Day under the mouse pointer or the keyboard cursor in the balance chart (#593).
    var chartHoverDay: String? { didSet { updateStreamHighlight() } }
    /// Day card of the stream that belongs to the chart marker; its header is highlighted.
    var streamHighlightDay: String?
    /// Per day: how many stream elements (header, rows) cross the tracking line right now.
    @ObservationIgnored var scrollCrossing: [String: Int] = [:]
    /// Booking selected by a day jump: its selection must not scroll the stream again, or the
    /// minimal "make visible" scroll overrides the jump and leaves the row at the bottom edge.
    @ObservationIgnored var jumpSelectedBookingID: Booking.ID?

    // MARK: State used by AppModel+Documents.swift

    /// Folder that receives a copy of every document (nil = off). Per Mac, not per vault.
    var documentMirrorPath: String? = AppDefaults.store.string(forKey: "documents.mirrorDir")
    /// Result of the latest mirror run, for the settings.
    var documentMirrorStatus: String?
    var mirrorRunning = false
    var documentsVersion = 0 { didSet { refreshSidebarCounts() } }
    /// Account whose statements (HKEKA) are being fetched by the running session.
    var statementsAccountID: Int64?
    var statementsCountBefore = 0
    /// comdirect FinTS login whose Postbox is fetched now ("Postbox jetzt abrufen", #838).
    var postboxConnectionID: Int64?
    /// Account whose login syncs only it ("<Konto> abrufen", #1124). Set by
    /// `requestSyncAccount`, kept through prompts and retries, cleared by a
    /// finished or cancelled sync and by `requestFullSync`.
    var syncAccountID: Int64?
    /// Decrypted copy shown in QuickLook; removed again as soon as the
    /// preview closes or shows another document (and on lock / quit).
    var quickLookURL: URL? {
        didSet {
            if let old = oldValue, old != quickLookURL { try? FileManager.default.removeItem(at: old) }
        }
    }

    // MARK: State used by AppModel+Logos.swift

    /// Bumped whenever a domain override changes -> signets refetch.
    var logoVersion = 0
    var logoInflight: [String: Task<(image: Image, pixels: Int)?, Never>] = [:]

    // MARK: State used by AppModel+Editing.swift

    /// Category refresh in flight; only a newer category change or a vault
    /// switch cancels it, so the totals it brings can't get lost.
    @ObservationIgnored var categoryRefreshTask: Task<Void, Never>?
    /// Last "Geprüft" write for a multiple selection (#725); the next one waits
    /// for it, so quick toggles reach the vault in order.
    @ObservationIgnored var checkedWriteTask: Task<Void, Never>?

    // MARK: State used by AppModel+Connections.swift

    /// Last queued background settings write; the next one waits for it, so
    /// two quick edits reach the vault in the order they were made.
    @ObservationIgnored var settingsWriteTask: Task<Void, Never>?
    /// All banks Enable Banking offers (`GET /aspsps`); empty until loaded or without credentials.
    var livePsd2Banks: [Psd2Bank] = []
    /// Enable Banking connections the last MoneyMoney import set up, with the
    /// accounts to link to the user's application – shown in the Enable
    /// Banking setup so they can be linked while activating it.
    var psd2LinkHints: [MoneyMoneyDbPsd2Connection] = []

    // MARK: State used by AppModel+Sync.swift

    /// Hook for tests: runs the action's sync instead of the real one.
    @ObservationIgnored var refreshSyncOverride: ((RefreshSyncAction) -> Void)?
    var syncingConnectionIDBeforeError: Int64?
    /// PIN of the sync that just failed (memory only, cleared in `finishSync`).
    var failedSyncSecret: String?

    public init(options: LaunchOptions = .current) {
        self.options = options
        StartupClock.mark("AppModel.init begin")
        runningBalanceObserver = AppDefaults.store.observe(\.showRunningBalance, options: [.old, .new]) { [weak self] _, change in
            guard let on = change.newValue, on != change.oldValue else { return }
            Task { @MainActor in self?.runningBalanceSettingChanged(on: on) }
        }
        if options.freshVault || options.demoSeed {
            // Developer switches only (screenshots): synchronous, not the normal start path.
            GiroCrabCore.setLanguage(code: options.simulateSystemLanguage ?? AppLanguage.coreCode)
        }
        if options.freshVault {
            openFreshVault()
            return
        }
        if !options.demoSeed {
            // The last chosen period (#840); no vault yet, so its reload is a no-op.
            // Demo starts keep `.all` for reproducible screenshots.
            if let saved = Self.storedPeriod { period = saved }
            // Normal start: zero I/O and no FFI here. The first frame shows the loading view;
            // everything else (language, vault check, demo seeding) runs in `bootstrap()`.
            vaultState = .starting
            StartupClock.mark("AppModel.init end")
            return
        }
        if options.demoSeed {
            openDemoVault()
            if options.demoSheetName == "account-selection" || options.demoSettings == "banks:select" {
                // a second login reaching accounts the first one delivers (#346)
                _ = try? vault?.seedDemoAccountSelection()
                reloadAll()
            }
            switch options.initialView {
            case "alltag": scope = .everyday
            case "sparplaene", "sparpläne", "investments": scope = .investments
            case "belege", "documents": sidebarSelection = .documents
            case "geplant", "planned": sidebarSelection = .planned
            case "neu", "new": sidebarSelection = .newBookings
            case "lastschriften", "debits": sidebarSelection = .directDebits
            case "abos", "subscriptions": sidebarSelection = .subscriptions
            case "vermoegen", "vermögen", "wealth": sidebarSelection = .wealth
            case "vermoegen-cash": sidebarSelection = .wealth; wealthScope = .cash
            case "vermoegen-wertpapiere": sidebarSelection = .wealth; wealthScope = .securities
            case "vermoegen-sachwerte": sidebarSelection = .wealth; wealthScope = .tangibles
            default: break
            }
            if let q = options.selectAccount {
                // an exact group name selects the group (e.g. the order
                // overview `--select Bestellungen`); otherwise the account whose
                // name contains the text, else a group containing it
                if let g = userGroups.first(where: { $0.name.lowercased() == q && !$0.isUngrouped }) {
                    sidebarSelection = .userGroup(g.uuid)
                } else if let a = allAccounts.first(where: { $0.name.lowercased().contains(q) }) {
                    sidebarSelection = .account(a.id)
                    if options.depotTab == "activities" { depotTab = .activities }
                    if options.depotTab == "plans" { depotTab = .plans }
                    selectedBookingID = bookings.first?.id
                } else if let g = userGroups.first(where: { $0.name.lowercased().contains(q) && !$0.isUngrouped }) {
                    sidebarSelection = .userGroup(g.uuid)
                }
            }
            switch options.demoFilter {
            case "income": directionFilter = .income
            case "expense", "expenses": directionFilter = .expense
            default: break
            }
            reloadBookings()
            if let q = options.pickBooking, let b = bookings.first(where: { $0.merchantName.lowercased().contains(q) || $0.counterparty.lowercased().contains(q) }) {
                selectedBookingID = b.id
                // iPhone: the inspector is a sheet that otherwise only a tap opens; UI audits and
                // simulator screenshots need it (docs/ui-audit.md). Ignored where it is a column.
                showBookingSheet = true
                if options.merchantList { focusMerchant(of: b) }
            }
            // Sachwerte (#87): --pick also selects an item by name
            if let q = options.pickBooking, case .account(let id) = sidebarSelection, isTangible(id),
               let item = assetItems(id).first(where: { $0.setup.name.lowercased().contains(q) }) {
                selectAssetItem(item.id)
            }
            if let sheet = options.demoSheetName {
                let demoPin = pinVault()
                // --demo-sheet report:<sheet> opens the bug report over that sheet
                Task { @MainActor [weak self] in
                    try? await Task.sleep(nanoseconds: 600_000_000)
                    guard let self, let demoPin, self.isCurrent(demoPin), self.demoActive else { return }
                    self.presentDemoSheet(sheet)
                }
            }
            if let settings = options.demoSettings {
                let parts = settings.split(separator: ":").map(String.init)
                settingsTab = SettingsTab(demoName: parts[0]) ?? .general
                demoSettingsSheet = parts.count > 1 ? parts[1] : nil
                let groups = parts[0] == "groups"   // the group editor is a sheet of the main window now
                Task { @MainActor [weak self] in
                    try? await Task.sleep(nanoseconds: 600_000_000)
                    if groups { self?.showGroupManager = true } else { self?.settingsRequested = true }
                }
            }
            if options.demoSync {
                Task { @MainActor [weak self] in
                    try? await Task.sleep(nanoseconds: 400_000_000)
                    self?.requestSyncAll()
                }
            }
        }
    }

    /// Screenshot helper: open a sheet pre-filled with fictional data.
    private func presentDemoSheet(_ name: String) {
        switch name {
        case "sync-run", "sync-run-done":
            // "Alle abrufen" window (docs/ABRUF_UI.md) with every status, or its end
            presentDemoSyncRun(finished: name == "sync-run-done")
        case "refund-split", "refund-negative", "refund-linked":
            guard demoActive else { return }
            Task { await prepareRefundDemo(name) }
        case "mandate", "collection", "collection-files", "mandate-select":
            // Lastschriften (#143): the mandate form / the collection sheet
            Task { @MainActor [weak self] in
                guard let self else { return }
                await self.reloadMandates()
                if name == "mandate" { self.newMandate(); self.mandateDraft?.name = "Mia Beispiel"; self.mandateDraft?.iban = "DE89 3704 0044 0532 0130 00"
                    self.mandateDraft?.reference = "M-2026-001"; self.mandateDraft?.amountText = "12,50"
                    self.mandateDraft?.purpose = "Mitgliedsbeitrag" }
                else if name == "mandate-select" {
                    // the mandate with the returned collection, selected for the inspector
                    self.selectedMandateID = self.mandates.first { $0.reference == "M-2025-014" }?.id
                } else {
                    self.openCollection()
                    // `collection-files`: the step after "Dateien erzeugen", with the submit area
                    if name == "collection-files" { self.buildCollection(dueDate: Date().addingTimeInterval(5 * 86_400)) }
                }
            }
        #if os(macOS)
        case "toolbar":
            ToolbarLayoutStore.shared.isCustomizing = true // Ansicht › Symbolleiste anpassen … (#2049)
        #endif
        case "tags", "tags-accounts":
            // Konten › Tags verwalten … (#228); `tags-accounts`: the first tag's bookings per account
            showTagManager = true
        case "tag-filter":
            // the header's tag filter (#228, part 3) with the first tag ticked
            if let first = tags.first { tagFilter = BookingTagFilter(tagIDs: [first.id]) }
            showTagFilter = true
        case "account-selection":
            // choice of accounts another login already delivers (#346)
            accountSelectionConnection = connections.last
        case "icon-color":
            // the "Symbol & Farbe" popover of the first account (#167)
            if let a = allAccounts.first { iconColorTarget = .account(a.id) }
        case "icon-color-category":
            // the "Symbol & Farbe" popover of the first main category (#168)
            if let c = categories.first(where: { $0.depth == 0 }) { iconColorTarget = .category(c.id) }
        case "category":
            // "Neue Unterkategorie" sheet of the first main category (#168)
            if let c = categories.first(where: { $0.depth == 0 }) {
                newCategoryRequest = NewCategoryRequest(parent: c.id)
            }
        case "split":
            // "Umsatz aufteilen" › „50 %“ of the first expense (#1663)
            if let b = bookings.first(where: { $0.amountCents < 0 }) { openSplit(b, percent: 50) }
        case "export":
            // Export dialog on the current view's demo bookings.
            period = Period.previousMonth()
            openBookingExport()
        case "print":
            // Print dialog (GitHub #53) on last month's demo bookings.
            period = Period.previousMonth()
            showPrintSheet = true
        case "batch-transfer", "batch-transfer-confirm", "batch-transfer-scheduled":
            batchDraft.rows = BatchRow.samples(50)
            openBatchTransfer()
            if name == "batch-transfer-scheduled" { batchDraft.scheduled = true }
        case "standing-order-delete":
            // the demo orders cannot be changed at the bank; the draft only shows what would be deleted
            if let o = try? vault?.listStandingOrders(accountIds: []).first { openStandingDemo(StandingDraft(order: o, action: .delete)) }
        case "standing-order", "standing-order-confirm":
            newStandingOrder()
            standingDraft.name = "Stadtwerke München"
            standingDraft.iban = BatchRow.grouped("DE89370400440532013000")
            standingDraft.amountText = Money.plain(8500)
            standingDraft.purpose = "Abschlag Strom Kd-Nr 482910"
            standingDraft.execDay = 3
            standingDraft.syncDate(to: nil)
        case "transfer", "transfer-confirm", "transfer-girocode", "transfer-clipboard", "transfer-recipients",
             "transfer-suggestions":
            if let a = transferAccounts.first { sidebarSelection = .account(a.id) }
            openTransfer()
            // transfer-clipboard: empty form, the sheet offers the payment in its clipboard banner (#663)
            if name != "transfer-clipboard" { ParsedPayment.demo.apply(to: &transferDraft) }
        case "moneymoney":
            demoImportPreview = MoneyMoneyImportPreview(
                totalRows: 4820, newBookings: 4820, duplicatesSkippedOrEnriched: 0, notesCount: 312,
                dateRangeStart: "2012-01-03", dateRangeEnd: "2026-10-30",
                detectedCategories: ["Haushalt > Lebensmittel", "Gehalt", "Steuern", "Wohnen > Miete", "Mobilität > Tanken", "Freizeit > Restaurants", "Versicherungen", "Reisen"],
                sampleBookings: [], suggestedAccountName: "Import-Archiv", suggestedAccountId: nil)
            showMoneyMoneyImport = true
        case "recurring":
            showRecurringSheet = true
        case "find":
            #if os(macOS)
            ToolbarSearch.focus() // Bearbeiten › Suchen … (⌘F)
            #endif
        case "rules":
            openRuleEditor()
        case "rule-edit":
            // a rule opened in the editor (#179 pattern field)
            openRuleEditor(draft: rules.first)
        case "rule-tags":
            // a rule that only adds tags (#580)
            reloadRules()
            openRuleEditor(draft: rules.first { $0.categoryId == 0 } ?? rules.first)
        case "palette":
            showCommandPalette = true
        case "categorizer":
            if selectedBookingID == nil { selectedBookingID = bookings.first?.id }
            showCategorizer = true
        case "error":
            if let c = connections.first {
                showError(String(localized: "Abruf von „\(c.displayName)“ fehlgeschlagen"),
                          String(localized: "Die Bank hat nicht geantwortet (Zeitüberschreitung).")) { [weak self] in self?.requestSync(c) }
            }
        case "payee-match", "payee-close", "payee-nomatch":
            guard let connection = connections.first else { break }
            let result: PayeeMatch = name == "payee-match" ? .match : name == "payee-close" ? .closeMatch : .noMatch
            payeeCheck = PendingPayeeCheck(connection: connection, check: PayeeCheck(
                result: result, enteredName: "Stadtwerke Muenchen", iban: "DE89370400440532013000",
                bankName: result == .closeMatch ? "Stadtwerke München GmbH" : nil, reason: nil,
                notice: result == .noMatch ? "Wenn Sie die Überweisung trotzdem freigeben, kann das Geld an einen anderen Empfänger gehen." : nil))
        case let n where n == "add-bank" || n.hasPrefix("add-bank:"):
            // the original spelling (LaunchOptions lowercases --demo-sheet): "Sparkasse Köln"
            let args = CommandLine.arguments
            let raw = LaunchOptions.droppingReportPrefix(
                args.firstIndex(of: "--demo-sheet").flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil } ?? n)
            demoAddBank = String(raw.dropFirst("add-bank".count)).trimmingCharacters(in: CharacterSet(charactersIn: ":"))
            showAddBank = true
        case "moneymoney-db", "moneymoney-db:categories":
            #if os(macOS)
            demoDbPreview = Self.demoMoneyMoneyDbPreview(existingGiro: allAccounts.first { $0.kind == .checking })
            #endif
            showMoneyMoneyImport = true
        default: break
        }
    }

    /// Opens the MoneyMoney import. An import belongs in the own vault, so the
    /// demo data an empty vault starts with is left first.
    func openMoneyMoneyImport() {
        if options.demoSeed { showMoneyMoneyImport = true; return }
        runInOwnVault { [self] in showMoneyMoneyImport = true }
    }

    var isDemo: Bool { demoActive }

    /// Login `demo` (case-insensitive, PIN 12345) at any bank: the core simulates the
    /// bank without network access or FinTS product ID (Apple App Review).
    nonisolated static func isMagicDemoLogin(_ login: String) -> Bool {
        login.trimmingCharacters(in: .whitespaces).caseInsensitiveCompare("demo") == .orderedSame
    }

    /// Fixed catalog entry "Demo-Bank (Test & Vorschau)" in the bank search.
    func addDemoBank() {
        addFinTsConnection(name: "Demo-Bank", blz: "99999999", url: "https://demo.invalid/fints", login: "demo")
    }

    /// Loads (or reloads) the throw-away demo vault with fictitious data for all banks,
    /// including the simulated sync / TAN / transfer flows. Own data stays untouched.
    func loadDemoData() {
        openDemoVault()
    }
    var hasOwnVault: Bool { ownVault != nil }
    /// State of „Tresor-Schlüssel einfügen“ (key paste sheet).
    var keyAdoption: KeyAdoptionState = .idle
    /// Bumped by „Abbrechen“ in the paste sheet: a folder check still running
    /// for an earlier attempt sets nothing afterwards (#1503).
    @ObservationIgnored private var keyAdoptionAttempt = 0

    // MARK: - Vault lifecycle

    /// Called by the root view's first `onAppear`: decides lock vs. demo off the main thread.
    func bootstrap() {
        guard !bootstrapped, vaultState == .starting else { return }
        bootstrapped = true
        _ = Self.quickLookCleanupObserver
        StartupClock.mark("first frame (RootView.onAppear)")
        // last known count, before the vault is unlocked
        dockBadge.show()
        Task { @MainActor [weak self] in
            let mayHoldRealData = await Task.detached(priority: .userInitiated) { () -> Bool in
                // Core texts follow the language the app bundle resolved (German without a bundle).
                GiroCrabCore.setLanguage(code: AppLanguage.coreCode)
                // Decrypted QuickLook copies a crash or force quit may have left behind.
                Self.removeQuickLookFiles()
                return Self.vaultMayHoldRealData
            }.value
            guard let self else { return }
            if mayHoldRealData {
                self.vaultState = .locked
            } else {
                await self.openDemoVaultAsync()
            }
        }
    }

    @ObservationIgnored var bootstrapped = false

    /// Create + seed the throw-away demo vault on a background thread; only the finished
    /// vault is handed back to the main actor.
    private func openDemoVaultAsync() async {
        let result: Result<Vault, Error> = await Task.detached(priority: .userInitiated) {
            Result { try Self.makeDemoVault() }
        }.value
        StartupClock.mark("demo vault opened+seeded (background)")
        switch result {
        case .success(let v): adoptDemoVault(v)
        case .failure(let error): vaultState = .failed(describe(error))
        }
        StartupClock.mark("demo data loaded & shown")
    }

    /// The demo or fresh vault in the temp folder. Unit tests get one per
    /// process: `swift test --parallel` runs suites in several processes,
    /// which would otherwise lock each other's file. The app keeps the fixed
    /// name (`--keep-fresh-vault` reopens it on the next launch).
    nonisolated static func tempVaultURL(
        _ name: String,
        unitTests: Bool = runningUnitTests,
        pid: Int32 = ProcessInfo.processInfo.processIdentifier
    ) -> URL {
        if unitTests { _ = sweptStaleTestVaults }
        return FileManager.default.temporaryDirectory
            .appendingPathComponent(unitTests ? "\(name)-\(pid).girocrab" : "\(name).girocrab")
    }

    /// Test runs leave their `<name>-<pid>.girocrab` files behind (thousands
    /// piled up in the temp folder). Once per process, the first call removes
    /// the files of test processes that no longer run.
    nonisolated private static let sweptStaleTestVaults: Void = {
        let fm = FileManager.default
        let dir = fm.temporaryDirectory
        guard let names = try? fm.contentsOfDirectory(atPath: dir.path) else { return }
        for file in names where file.hasPrefix("GiroCrab-Demo-") || file.hasPrefix("GiroCrab-Fresh-") {
            // `<name>-<pid>.girocrab` plus its `-wal` / `-shm` sidecars.
            guard let dash = file.firstIndex(of: "-"),
                  let marker = file.range(of: ".girocrab"),
                  ["", "-wal", "-shm"].contains(String(file[marker.upperBound...]))
            else { continue }
            let rest = file[file.index(after: dash)..<marker.lowerBound]
            guard let pid = Int32(rest.split(separator: "-").last ?? "") else { continue }
            // kill(pid, 0) == 0: alive; EPERM: alive, owned by someone else.
            if kill(pid, 0) == 0 || errno == EPERM { continue }
            try? fm.removeItem(at: dir.appendingPathComponent(file))
        }
    }()

    nonisolated private static func makeDemoVault() throws -> Vault {
        let url = Self.tempVaultURL(runningUnitTests ? "GiroCrab-Demo-\(UUID().uuidString)" : "GiroCrab-Demo")
        for suffix in ["", "-wal", "-shm"] {
            try? FileManager.default.removeItem(atPath: url.path + suffix)
        }
        // Throw-away demo key (the demo vault holds only fictitious data).
        let key = Data((0..<32).map { UInt8(($0 * 7 + 3) & 0xFF) })
        let v = try Vault.open(path: url.path, key: key)
        _ = try v.seedDemoData()
        return v
    }

    private func adoptDemoVault(_ v: Vault) {
        resetSubscriptionState()
        cancelPsd2Enrollment()
        // pairs of the previous vault must not stay on screen
        closeDuplicates()
        vault = v
        accountsLoaded = false
        lockPreview = false
        demoActive = true
        vaultState = .open
        selectedBookingID = nil
        selectAllAccountsForReloadAll()
        reloadAll()
        // Sachwerte: the demo's gold items load real prices from the API
        refreshAssetPrices()
        #if os(macOS)
        selectedBookingID = (bookings.first(where: { $0.flow == .consumption && $0.documentCount > 0 }) ?? bookings.first(where: { $0.flow == .consumption }))?.id
        #endif
    }

    /// (developer) GIROCRAB_DEMO_VAULT=<file>: a ready demo vault (e.g. 30k bookings from
    /// `OUT=<file> cargo run --release --example category_perf`) opened as is, for profiling.
    /// nil when unset or empty. A path that does not exist is refused instead of becoming a new,
    /// empty vault (a typo would measure an empty list, #2148; Linux: dispatch.rs › prepared_demo_vault).
    static func preparedDemoVaultPath(_ environment: [String: String]) throws -> String? {
        guard let path = environment["GIROCRAB_DEMO_VAULT"], !path.isEmpty else { return nil }
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory), !isDirectory.boolValue else {
            throw CocoaError(.fileNoSuchFile, userInfo: [NSFilePathErrorKey: path])
        }
        return path
    }

    private func openDemoVault() {
        let url = Self.tempVaultURL(Self.runningUnitTests ? "GiroCrab-Demo-\(UUID().uuidString)" : "GiroCrab-Demo")
        let prepared: String?
        do {
            prepared = try Self.preparedDemoVaultPath(ProcessInfo.processInfo.environment)
        } catch {
            // refused before anything is touched: the own vault stays as it was
            vaultState = .failed(describe(error))
            return
        }
        if prepared == nil {
            for suffix in ["", "-wal", "-shm"] {
                try? FileManager.default.removeItem(atPath: url.path + suffix)
            }
        }
        // Throw-away demo key (the demo vault holds only fictitious data).
        let key = Data((0..<32).map { UInt8(($0 * 7 + 3) & 0xFF) })
        do {
            let v = try Vault.open(path: prepared ?? url.path, key: key)
            if prepared == nil { _ = try v.seedDemoData() }
            resetSubscriptionState()
            cancelPsd2Enrollment()
            // pairs of the own vault must not stay on screen over the demo
            closeDuplicates()
            vault = v
            accountsLoaded = false
            lockPreview = false
            demoActive = true
            vaultState = .open
            selectedBookingID = nil
            selectAllAccountsForReloadAll()
            reloadAll()
            refreshAssetPrices()
            #if os(macOS)
            // iPhone: a preselected booking would push the detail page over the list.
            selectedBookingID = (bookings.first(where: { $0.flow == .consumption && $0.documentCount > 0 }) ?? bookings.first(where: { $0.flow == .consumption }))?.id
            #endif
        } catch {
            vaultState = .failed(describe(error))
        }
    }

    /// Set once the --fresh-vault file was wiped in this process.
    private static var freshVaultWiped = false

    /// Developer switch --fresh-vault: empty personal vault without Keychain.
    /// Wiped only once per launch: SwiftUI may build further `AppModel`s
    /// (`State(initialValue:)` runs on every `RootView` init), and wiping again
    /// would delete the file the live model is still writing to.
    private func openFreshVault() {
        let url = Self.tempVaultURL("GiroCrab-Fresh")
        // --keep-fresh-vault reopens the file as it is (e.g. a restored copy).
        if !Self.freshVaultWiped, !options.keepFreshVault {
            Self.freshVaultWiped = true
            for suffix in ["", "-wal", "-shm"] {
                try? FileManager.default.removeItem(atPath: url.path + suffix)
            }
        }
        do {
            let v = try Vault.open(path: url.path, key: Data(repeating: 0x5A, count: 32))
            _ = try v.seedStarterCategories()
            ownVault = v
            useVault(v, demo: false)
            if let bank = options.tryAddBank,
               let kind = bankCatalog().first(where: { $0.name.lowercased().contains(bank) })?.kind {
                Task { @MainActor [weak self] in
                    try? await Task.sleep(nanoseconds: 500_000_000)
                    self?.addConnection(kind, login: "kunde-4711")
                }
            }
        } catch {
            vaultState = .failed(describe(error))
        }
    }

    /// Structural trace (no secrets) shared with the core's depot debug log.
    /// Off unless `GIROCRAB_DEPOT_DEBUG=1`; per-user temp dir, mode 0600,
    /// no symbolic links, 5 MB cap (same rules as `depot_debug.rs`).
    static let debugLogEnabled =
        ProcessInfo.processInfo.environment["GIROCRAB_DEPOT_DEBUG"]?
            .trimmingCharacters(in: .whitespaces) == "1"

    static func debugLog(_ msg: String) {
        guard debugLogEnabled else { return }
        let line = "\(Date()) \(msg)\n"
        guard let data = line.data(using: .utf8) else { return }
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("girocrab-depot-debug.log").path
        let fd = Darwin.open(path, O_WRONLY | O_CREAT | O_APPEND | O_NOFOLLOW, 0o600)
        guard fd >= 0 else { return }
        defer { Darwin.close(fd) }
        var st = Darwin.stat()
        guard Darwin.fstat(fd, &st) == 0, st.st_uid == Darwin.getuid(), st.st_nlink == 1 else { return }
        if st.st_mode & 0o077 != 0 { Darwin.fchmod(fd, 0o600) }
        if st.st_size > 5 * 1024 * 1024 { Darwin.ftruncate(fd, 0) }
        _ = data.withUnsafeBytes { Darwin.write(fd, $0.baseAddress, $0.count) }
    }

    nonisolated static var vaultURL: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
            .appendingPathComponent(AppVariant.folderName, isDirectory: true)
        try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        // Keychain bypass (dev): separate file, so the real vault is never opened with the throw-away key.
        return base.appendingPathComponent(VaultKeyManager.keychainBypassed ? "tresor-dev.girocrab" : "tresor.girocrab")
    }

    func unlock() {
        guard vaultState != .unlocking else { return }
        demoDismissedLock = false
        lockPreview = false
        vaultState = .unlocking
        Task {
            do {
                // A new key only while no vault file exists: with a file, a missing
                // key (e.g. iCloud Keychain not synced yet) is an error, never a
                // fresh key that would shadow the real one.
                let existingSize = (try? FileManager.default.attributesOfItem(atPath: Self.vaultURL.path)[.size] as? Int) ?? 0
                var key = try await VaultKeyManager.shared.unlock(allowCreate: existingSize == 0)
                defer { key.resetBytes(in: 0..<key.count) }
                let fileSize = (try? FileManager.default.attributesOfItem(atPath: Self.vaultURL.path)[.size] as? Int) ?? -1
                Self.debugLog("unlock: vault=\(Self.vaultURL.lastPathComponent) size=\(fileSize) key_created_new=\(VaultKeyManager.shared.lastUnlockCreatedKey)")
                // Opening (key derivation, migrations) and the emptiness check run off the
                // main thread: the lock screen's crab keeps moving meanwhile.
                let path = Self.vaultURL.path
                let (v, isEmpty) = try await Self.offMain { [key] () throws -> (Vault, Bool) in
                    let v = try Vault.open(path: path, key: key)
                    _ = try v.seedStarterCategories()
                    let connections = (try? v.listBankConnections()) ?? []
                    return (v, try v.accountCount() == 0 && connections.isEmpty)
                }
                StartupClock.mark("own vault opened (background)")
                await self.adoptOpenedOwnVault(v, isEmpty: isEmpty)
                if CloudSyncManager.shared.isEnabled {
                    await self.performSyncOrAutoAdopt(vault: v)
                }
            } catch {
                // Cancelled or failed: the action that asked for the own vault never runs in the demo.
                self.pendingOwnVaultAction = nil
                if self.ownVault == nil && !Self.vaultMayHoldRealData {
                    // Cancelled before any real data exists: back to the demo, never a dead end.
                    self.openDemoVault()
                } else {
                    self.vaultState = .failed(describe(error))
                }
            }
        }
    }

    /// The own vault is open after `unlock()`. An empty vault normally shows demo
    /// data, except when an add/import asked for the own vault (`runInOwnVault`):
    /// then the empty vault is shown and that action runs in it (#487).
    func adoptOpenedOwnVault(_ v: Vault, isEmpty: Bool) async {
        ownVault = v
        // Let the crab's unlock hop play on the lock screen before the main view replaces it.
        unlockCelebrating = !Motion.reduced
        defer { unlockCelebrating = false }
        let hop = Task { if !Motion.reduced { try? await Task.sleep(for: .milliseconds(320)) } }
        let pending = pendingOwnVaultAction
        pendingOwnVaultAction = nil
        if isEmpty && pending == nil {
            // Nothing synced yet: show demo bookings so the UI can be judged.
            AppDefaults.store.set(false, forKey: Self.realDataKey)
            await hop.value
            await openDemoVaultAsync()
            toast = String(localized: "Ihr Tresor ist noch leer – Sie sehen Demo-Daten")
        } else {
            await useOwnVaultAfterUnlock(v, hop: hop)
            if vault === v, !demoActive { pending?() }
        }
    }

    /// Set while the lock screen / unlock runs on behalf of an add or import
    /// that must not land in the demo vault; runs once the own vault is open.
    @ObservationIgnored var pendingOwnVaultAction: (() -> Void)?
    /// Starts the unlock for `runInOwnVault` (tests replace it: no Keychain, no vault file).
    @ObservationIgnored var requestOwnVaultUnlock: (() -> Void)?

    /// Runs `action` (add an account, import data) in the own vault, never in the demo.
    /// Demo shown and own vault open: switches, then runs. Own vault not open yet
    /// (fresh install): the unlock / key creation comes first, and the empty vault is
    /// kept instead of falling back to the demo; `action` runs after it opened.
    /// `allowDemo`: the explicit demo bank may stay in the demo while no own vault exists.
    func runInOwnVault(allowDemo: Bool = false, _ action: @escaping () -> Void) {
        guard demoActive else { action(); return }
        if let ov = ownVault {
            useVault(ov, demo: false)
            action()
        } else if allowDemo {
            action()
        } else {
            pendingOwnVaultAction = action
            vaultState = .locked
            if let request = requestOwnVaultUnlock { request() } else { unlock() }
        }
    }

    /// Merges the other devices' snapshots and writes this device's one.
    /// The open vault does this with its own key: no biometric prompt.
    /// Returns whether a sync started: never while iCloud Sync is off (a
    /// restore used to sync anyway, into the folder from an earlier setting).
    @discardableResult
    func syncNow() -> Bool {
        guard let v = ownVault, CloudSyncManager.shared.isEnabled else { return false }
        Task { await self.performSyncOrAutoAdopt(vault: v) }
        return true
    }

    /// Secondary device: the user pasted the vault key of the iCloud snapshot.
    /// Merges the snapshot with it, then switches this device's vault and
    /// keychain to that key so both devices share one key from now on.
    /// Progress and failure are published in `keyAdoption`, so the sheet stays open
    /// and shows the reason instead of vanishing (#646).
    func adoptSyncKey(_ text: String) {
        guard keyAdoption != .working else { return }
        let pasted: Data
        do { pasted = try VaultKeyManager.parseKey(text) } catch {
            keyAdoption = .failed(describe(error)); return
        }
        guard let v = ownVault else {
            if demoActive {
                // Fresh install showing the demo: open (create) the own, empty vault first, then adopt.
                keyAdoption = .working
                pendingOwnVaultAction = { [weak self] in
                    guard let self else { return }
                    self.keyAdoption = .idle
                    self.adoptSyncKey(text)
                }
                vaultState = .locked
                if let request = requestOwnVaultUnlock { request() } else { unlock() }
            } else if isMissingKeyRecoveryAllowed {
                adoptSyncKeyWhileLocked(pasted)
            } else {
                keyAdoption = .failed(String(localized: "Bitte zuerst Ihren eigenen Tresor öffnen, dann den Schlüssel einfügen."))
            }
            return
        }
        keyAdoption = .working
        Task {
            do {
                let current = try await VaultKeyManager.shared.unlock()
                let cloud = CloudSyncManager.shared
                // A sync already running would make this one return at once and leave
                // the previous run's result behind (#1503): wait for it first.
                await cloud.waitUntilIdle()
                await cloud.sync(vault: v, remoteKey: pasted, mergeOnly: true)
                if let e = cloud.lastError { self.keyAdoption = .failed(e); self.toast = e; return }
                // Also with the device's own key (#1503): nothing found and nothing here
                // means the other device syncs elsewhere, not „done“.
                let hasData = ((try? v.accountCount()) ?? 0) > 0 || connectionsExist(v)
                if !cloud.lastMergeFoundSnapshot && !hasData {
                    // Name the place and offer another folder (#1503): the sheet stays open.
                    self.keyAdoption = .notFound(KeyAdoptionState.notFoundMessage(location: cloud.location), searched: cloud.folderName)
                    return
                }
                if pasted != current {
                    try v.rekey(newKey: pasted)
                    do {
                        // On failure importKey writes `current` back into the keychain.
                        try VaultKeyManager.shared.importKey(pasted, replacing: current)
                    } catch {
                        // keep vault and keychain consistent: both on `current` again
                        try? v.rekey(newKey: current)
                        throw error
                    }
                }
                await cloud.sync(vault: v)
                self.finishKeyAdoption(vault: v)
                self.keyAdoption = .done
                self.toast = String(localized: "Tresor-Schlüssel übernommen – iCloud Sync aktiv")
            } catch {
                self.keyAdoption = .failed(describe(error)); self.toast = describe(error)
            }
        }
    }


    /// Test hooks so recovery tests never touch the user's real vault or Keychain.
    @ObservationIgnored var recoveryVaultURLOverride: URL?
    @ObservationIgnored var storeRecoveredKeyHandler: (Data) throws -> Void = { try VaultKeyManager.shared.storeRecoveredKey($0) }

    /// True when the last unlock failed because the keychain entry for an existing vault is missing.
    public var isMissingKeyRecoveryAllowed: Bool {
        guard ownVault == nil, !demoActive, case .failed(let msg) = vaultState else { return false }
        return msg == VaultKeyManager.KeyError.keyMissing.errorDescription
    }

    /// Recovery when `tresor.girocrab` exists on disk (or in iCloud) while the keychain lost its entry (`KeyError.keyMissing`).
    private func adoptSyncKeyWhileLocked(_ pasted: Data) {
        keyAdoption = .working
        let path = (recoveryVaultURLOverride ?? Self.vaultURL).path
        let storeKey = storeRecoveredKeyHandler
        // „Abbrechen“ bumps the counter: a dropped attempt never stores a key or opens the vault.
        let attempt = keyAdoptionAttempt
        Task {
            do {
                let exists = ((try? FileManager.default.attributesOfItem(atPath: path)[.size] as? Int) ?? 0) > 0
                if exists {
                    let (opened, isEmpty) = try await Self.offMain { () throws -> (Vault, Bool) in
                        let v = try Vault.open(path: path, key: pasted)
                        _ = try v.seedStarterCategories()
                        let connections = (try? v.listBankConnections()) ?? []
                        return (v, try v.accountCount() == 0 && connections.isEmpty)
                    }
                    guard attempt == self.keyAdoptionAttempt else { return }
                    try storeKey(pasted)
                    // like `unlock()`: `useOwnVaultAfterUnlock` opens the UI only from `.unlocking`
                    self.vaultState = .unlocking
                    await self.adoptOpenedOwnVault(opened, isEmpty: isEmpty)
                    let cloud = CloudSyncManager.shared
                    if cloud.isEnabled {
                        await cloud.waitUntilIdle()
                        if cloud.isEnabled { await cloud.sync(vault: opened) }
                    }
                    // Locked (or swapped) during the awaits: a released vault is never shown again.
                    guard self.ownVault === opened else { self.keyAdoption = .idle; return }
                    self.finishKeyAdoption(vault: opened)
                    self.keyAdoption = .done
                    self.toast = String(localized: "Tresor-Schlüssel übernommen – iCloud Sync aktiv")
                } else {
                    // The provisional vault at the final path goes away unless its key was stored.
                    var keepFile = false
                    defer { if !keepFile { try? FileManager.default.removeItem(atPath: path) } }
                    let tempKey = pasted
                    let opened = try await Self.offMain { () throws -> Vault in
                        let v = try Vault.open(path: path, key: tempKey)
                        _ = try v.seedStarterCategories()
                        return v
                    }
                    let cloud = CloudSyncManager.shared
                    await cloud.waitUntilIdle()
                    await cloud.sync(vault: opened, remoteKey: pasted, mergeOnly: true)
                    if let e = cloud.lastError {
                        self.keyAdoption = .failed(e); self.toast = e; return
                    }
                    let hasData = ((try? opened.accountCount()) ?? 0) > 0 || self.connectionsExist(opened)
                    if !cloud.lastMergeFoundSnapshot && !hasData {
                        self.keyAdoption = .notFound(KeyAdoptionState.notFoundMessage(location: cloud.location), searched: cloud.folderName)
                        return
                    }
                    guard attempt == self.keyAdoptionAttempt else { return }
                    try storeKey(pasted)
                    keepFile = true
                    self.vaultState = .unlocking
                    await self.adoptOpenedOwnVault(opened, isEmpty: !hasData)
                    // Reading the snapshot was needed for recovery; publishing one only with iCloud Sync on.
                    if cloud.isEnabled { await cloud.sync(vault: opened) }
                    guard self.ownVault === opened else { self.keyAdoption = .idle; return }
                    self.finishKeyAdoption(vault: opened)
                    self.keyAdoption = .done
                    self.toast = String(localized: "Tresor-Schlüssel übernommen – iCloud Sync aktiv")
                }
            } catch {
                self.keyAdoption = .failed(describe(error)); self.toast = describe(error)
            }
        }
    }

    /// „Ordner wählen …“ in the paste sheet after no vault was found (#1503):
    /// syncs via the picked folder from now on and adopts the pasted key there.
    /// A folder without a vault is refused, so adopting never starts a new vault.
    func adoptSyncKey(_ text: String, folder url: URL, wait: TimeInterval = 6) {
        guard keyAdoption != .working else { return }
        keyAdoption = .working
        let attempt = keyAdoptionAttempt
        Task {
            let picked = await ICloudFolderMigration.inspectPicked(url, wait: wait)
            // „Abbrechen“ while iCloud was still listing the folder: change nothing.
            guard attempt == self.keyAdoptionAttempt else { return }
            if let message = KeyAdoptionState.pickedFolderMessage(picked) {
                // names the folder just picked, not the one still configured
                self.keyAdoption = .notFound(message, searched: ICloudFolderMigration.displayName(for: url)); return
            }
            do { try CloudSyncManager.shared.setFolder(url, chosen: true) } catch {
                self.keyAdoption = .failed(describe(error)); return
            }
            self.keyAdoption = .idle
            self.adoptSyncKey(text)
        }
    }

    /// „Abbrechen“ in the paste sheet: a running folder check is dropped (#1503).
    func cancelKeyAdoption() {
        keyAdoptionAttempt += 1
        if keyAdoption == .working { keyAdoption = .idle }
    }

    /// After a pasted key opened the synced vault: switch from the demo to it and
    /// remember that real data exists, so the next start asks for unlock instead of
    /// showing the welcome/demo screen again (#308).
    func finishKeyAdoption(vault v: Vault) {
        let hasData = ((try? v.accountCount()) ?? 0) > 0 || connectionsExist(v)
        if hasData || !demoActive {
            useVault(v, demo: false)
            CloudSyncManager.shared.startAutoSync(vault: v) { [weak self] in self?.reloadAllInBackground() }
        } else {
            reloadAll()
        }
    }

    /// After a restore (#1090): waits for a running sync, then syncs the restored
    /// vault (`CloudSyncManager.syncWhenIdle`). `onStart` runs once that sync has
    /// started; false (and no `onStart`) when iCloud Sync is off, was switched
    /// off or the vault was locked/released during the wait, or it did not run.
    @discardableResult
    func syncRestoredVault(onStart: @escaping @MainActor () -> Void) async -> Bool {
        guard let v = ownVault, CloudSyncManager.shared.isEnabled else { return false }
        return await performSyncOrAutoAdopt(vault: v, whenIdle: onStart)
    }

    @discardableResult
    private func performSyncOrAutoAdopt(vault v: Vault, whenIdle onStart: (@MainActor () -> Void)? = nil) async -> Bool {
        // Locked before this task ran: a released vault is never synced.
        guard ownVault === v else { return false }
        let ran: Bool
        if let onStart {
            // Checked right before the sync starts (no await in between), so a
            // vault locked during the wait is never written (#1090).
            ran = await CloudSyncManager.shared.syncWhenIdle(
                vault: v, onStart: onStart, isCurrent: { [weak self] in self?.ownVault === v })
        } else {
            ran = await CloudSyncManager.shared.sync(vault: v)
        }
        // Locked or swapped meanwhile (also the sync after unlocking): don't restart
        // auto sync or reload a released vault. Each unlock opens a new `Vault`, so a
        // stale run never matches the next session's vault.
        guard ownVault === v else { return ran }
        CloudSyncManager.shared.startAutoSync(vault: v) { [weak self] in self?.reloadAllInBackground() }
        if CloudSyncManager.shared.legacyFolderWritten {
            self.toast = String(localized: "Ein anderes Gerät nutzt noch eine ältere GiroCrab-Version und schreibt in den alten Ordner. Bitte alle Geräte aktualisieren.")
        }
        if ((try? v.accountCount()) ?? 0) > 0 || self.connectionsExist(v) {
            if self.demoActive {
                self.useVault(v, demo: false)
            } else {
                self.reloadAll()
            }
        } else {
            self.reloadAll()
        }
        return ran
    }

    func connectionsExist(_ v: Vault) -> Bool {
        ((try? v.listBankConnections()) ?? []).isEmpty == false
    }

    /// `useVault(v, demo: false)` for the unlock: the lock screen stays (crab animated)
    /// while the first lists load off the main thread; the main view appears with them.
    func useOwnVaultAfterUnlock(_ v: Vault, hop: Task<Void, Never>) async {
        // Without a vault the selection reset loads nothing: its `didSet` would
        // otherwise scan the bookings synchronously, before the load below.
        vault = nil
        resetSubscriptionState()
        selectedBookingID = nil
        sidebarSelection = .allAccounts
        vault = v
        demoActive = false
        AppDefaults.store.set(true, forKey: Self.realDataKey)
        logoCache = [:]; institutionLogoCache = [:]
        // nothing of the vault shown before (demo) may appear under the new one
        page = nil; bookings = []; history = []; categoryOtherCurrencies = []; listBalances = ListBalances()
        assetClassificationVersion += 1
        // cheap, indexed calls; everything that scans bookings goes off the main thread
        reloadAccounts()
        reloadRules()
        reloadTags()
        reloadSettings()
        mirrorDocumentsIfEnabled()
        startSelectionLoad()
        loadDashboard()
        await selectionLoadTask?.value
        await hop.value
        StartupClock.mark("own vault loaded (background)")
        // locked, or switched to the demo, while loading
        guard vault === v, vaultState == .unlocking else { return }
        vaultState = .open
        selectedBookingID = bookings.first?.id
        startAutoSync()
        reconcileEnableBankingKey()
        writeSuggestionEvalIfAsked()
    }

    func useVault(_ v: Vault, demo: Bool) {
        if vault !== v {
            cancelPsd2Enrollment()
            // pairs of the previous vault (demo ↔ own) must not stay on screen
            closeDuplicates()
            // their bookings are the previous vault's: a confirmation must not write them here
            newCategoryRequest = nil
            splitCategoryRequest = nil
        }
        resetSubscriptionState()
        vault = v
        demoActive = demo
        // The accounts loaded so far are the previous vault's (demo ↔ own): a waiting link
        // waits for this vault's (`applyAccountGroups`).
        accountsLoaded = false
        if !demo { AppDefaults.store.set(true, forKey: Self.realDataKey) }
        vaultState = .open
        selectedBookingID = nil
        selectAllAccountsForReloadAll()
        logoCache = [:]
        reloadAll()
        selectedBookingID = bookings.first?.id
        if demo { stopAutoSync() } else { startAutoSync() }
        if !demo { reconcileEnableBankingKey() }
        if !demo { writeSuggestionEvalIfAsked() }
    }

    /// (developer) `--eval-suggestions <file>`: the accuracy report of the own vault (#664).
    func writeSuggestionEvalIfAsked() {
        guard let path = options.evalSuggestions else { return }
        Task { [weak self] in
            let report = (try? await self?.vaultOffMain { try $0.evaluateSuggestions() }) ?? nil
            let text = report ?? "evaluate_suggestions failed or the vault was locked\n"
            try? text.write(toFile: path, atomically: true, encoding: .utf8)
            print(text)
        }
    }

    /// Switch to the demo data (own vault stays unlocked in the background).
    func showDemo() {
        guard !demoActive else { return }
        openDemoVault()
    }

    /// Switch back to the personal vault (unlocks it first if needed).
    func showOwnVault() {
        if let ov = ownVault {
            useVault(ov, demo: false)
        } else {
            vaultState = .locked
            unlock()
        }
    }

    /// Set when the user left the demo to the lock screen: no automatic prompt then.
    var demoDismissedLock = false
    /// „App zurücksetzen“ is running (guards against a second start).
    var isResettingApp = false

    nonisolated private static let realDataKey = "girocrab.hasRealData"

    /// Real data may exist in the (encrypted, hence unreadable while locked) vault.
    /// Without a stored answer, an existing vault file counts as real data.
    nonisolated static var vaultMayHoldRealData: Bool {
        if let v = AppDefaults.store.object(forKey: realDataKey) as? Bool { return v }
        return FileManager.default.fileExists(atPath: vaultURL.path)
    }

    /// The personal vault is what is shown (not the demo): must be locked in the background.
    var holdsRealData: Bool { ownVault != nil && !demoActive }

    /// Demo only: shows the lock screen once so the protection can be tried out.
    /// Unlocking afterwards opens the personal vault (or comes back to the demo while it is empty).
    var lockPreview = false
    func previewLock() {
        guard demoActive, ownVault == nil, !Self.vaultMayHoldRealData else { return }
        lockPreview = true
        demoDismissedLock = true
        vaultState = .locked
    }

    /// Leaves the lock-screen preview back to the demo (never offered with real data).
    func endLockPreview() {
        guard lockPreview, !Self.vaultMayHoldRealData else { return }
        lockPreview = false
        openDemoVault()
    }

    func lock() {
        guard holdsRealData else { return }
        // an open tag sheet keeps what it changed
        if showTagManager { applyTagDraft() }
        demoDismissedLock = true
        let hadSchedule = hasScheduledBankSync
        releaseVaultState()
        scheduledBankSyncPaused = hadSchedule
        vaultState = .locked
    }

    /// Cancels every task, drops the vault and clears what it loaded (shared by `lock()` and the app reset).
    func releaseVaultState() {
        newCategoryRequest = nil
        splitCategoryRequest = nil
        scheduledBankSyncPaused = false
        reportPick = nil
        // before the reset deletes the keychain items: no upload may recreate them (#962)
        enableBankingLoginTask?.cancel()
        enableBankingLoginTask = nil
        enableBankingUploadGate.close()
        enableBankingUploadGate = EnableBankingUploadGate()
        enableBankingLoginConflicts = []
        closeDuplicates()
        scopeLoadTask?.cancel()
        categoryRefreshTask?.cancel()
        dashboardTask?.cancel()
        endSelectionLoad()
        dropPendingPage()
        // a ⌘A waiting at lock time must not run on the first list after unlocking (#1696)
        selectAllAfterReload = false
        shownListFilter = nil
        merchantStatsTask?.cancel()
        merchantStatsCache = [:]
        categorySuggestionTask?.cancel()
        listSuggestionsTask?.cancel()
        searchTask?.cancel()
        loanStore.loadTask?.cancel()
        loanStore.loans = []; loanStore.linkByBooking = [:]
        stopAutoSync()
        endBankDialogsForLock()
        quickLookURL = nil
        Self.removeQuickLookFiles()
        CloudSyncManager.shared.stopAutoSync(flushing: true)
        ownVault = nil
        demoActive = false
        vault = nil
        resetSubscriptionState()
        accountsLoaded = false
        groups = []; userGroups = []; accountsByID = [:]; accountMarkers = [:]; bookings = []; categories = []; categoryTree = []; rules = []; tags = []; suspendsFilterReloads = true; tagFilter = BookingTagFilter(); suspendsFilterReloads = false; showTagFilter = false; showTagManager = false; tagDraft = TagDraft(); connections = []; settings = []
        page = nil; listBalances = ListBalances(); dashboard = nil; merchantStats = nil; merchantAccountStats = nil; categorySuggestion = nil; listSuggestions = [:]; logoCache = [:]; institutionLogoCache = [:]
    }

    /// Locking ends every bank dialog: no session keeps writing into the vault,
    /// no PIN/TAN prompt comes back after unlocking, no PIN stays in memory.
    private func endBankDialogsForLock() {
        cancelPsd2Enrollment()
        pollTask?.cancel()
        pollTask = nil
        let session = activeSession
        let transfer = activeTransfer
        activeSession = nil
        activeTransfer = nil
        activeChallenge = nil
        payeeCheck = nil
        pendingLogin = nil
        setupRequest = nil
        // the sheet may go without its onDismiss: a stale wait would block scheduled syncs (#1831)
        afterSettingsDismiss = nil
        webLoginConnection = nil
        syncingConnectionID = nil
        historyIncomplete = [:]
        quietSyncConnectionID = nil
        // the failure text may name a bank: gone with the vault
        autoSyncStatus = AutoSyncStatus()
        clearSyncTargets()
        syncGeneration &+= 1
        resetSyncBatch()
        transferBusy = false
        showTransferSheet = false
        showBatchSheet = false
        showStandingSheet = false
        activeTransferIsBatch = false
        activeTransferIsDebit = false
        activeTransferIsStanding = false
        debitRun = nil
        // the whole draft: name, IBAN and amount are personal too (#881)
        transferDraft = TransferDraft()
        batchDraft.pin = ""
        standingDraft = StandingDraft()
        standingOrders = []
        Task {
            await session?.cancel()
            _ = await transfer?.cancel()  // result cannot be shown once locked
        }
    }

    // MARK: - Off-main vault access

    /// Runs a core call against the open vault off the main thread. Returns `nil` when the
    /// vault is locked or was swapped (lock, demo switch) while the read ran, so a
    /// caller never publishes data from a vault that is no longer current.
    /// Use this for every core call from UI code that may take longer than a frame.
    func vaultOffMain<T: Sendable>(_ work: @escaping @Sendable (Vault) throws -> T) async throws -> T? {
        guard let vault else { return nil }
        let result = try await Self.offMain { try work(vault) }
        guard self.vault === vault else { return nil }
        return result
    }

    /// For writes and imports: throws when no vault is open, but always returns the
    /// result of a call that ran – a committed write is never reported as failed just
    /// because the vault was swapped meanwhile. Multi-step jobs use `pinVault()`.
    func requireVaultOffMain<T: Sendable>(_ work: @escaping @Sendable (Vault) throws -> T) async throws -> T {
        guard let pin = pinVault() else { throw CoreError.Database(message: "vault locked") }
        return try await pin.run(work)
    }

    /// The open vault, bound for a job of several calls (FNZ import): every step and the
    /// final checkpoint hit the vault the job started on, even if the user locks or
    /// switches to the demo meanwhile. Check `isCurrent` before publishing results.
    func pinVault() -> VaultPin? {
        vault.map { VaultPin(vault: $0) }
    }

    /// Whether `pin` still refers to the open vault.
    func isCurrent(_ pin: VaultPin) -> Bool { vault === pin.vault }

    /// Whether a vault is open – what views check instead of touching `vault`.
    var isUnlocked: Bool { vault != nil }

    /// Validates Enable Banking credentials against the API (async core call).
    func checkEnableBankingApplication(applicationId: String, privateKeyPem: String, redirectUrl: String) async throws -> EnableBankingAppCheck {
        guard let vault else { throw CoreError.Database(message: "vault locked") }
        return try await vault.checkEnableBankingApplication(applicationId: applicationId, privateKeyPem: privateKeyPem, redirectUrl: redirectUrl)
    }

    /// Path of the open vault file (Einstellungen › Tresor).
    var vaultFilePath: String? { vault?.filePath() }

    /// Runs blocking core calls off the main thread; cancelling the caller cancels the work.
    /// File-private: UI code goes through `vaultOffMain` / `VaultPin`, which carry the vault.
    nonisolated static func offMain<T: Sendable>(_ work: @escaping @Sendable () throws -> T) async throws -> T {
        let job = Task.detached(priority: .userInitiated) {
            try Task.checkCancellation()
            return try work()
        }
        return try await withTaskCancellationHandler { try await job.value } onCancel: { job.cancel() }
    }

    // MARK: - Core-call helper

    /// Runs a synchronous core call on the main actor and shows its error, if any.
    func runCore(_ body: () throws -> Void) {
        do { try body() } catch { errorMessage = describe(error) }
    }
}

/// A vault bound to one job (see `AppModel.pinVault`). Views hold this instead of the
/// vault itself; every call runs off the main thread.
struct VaultPin: Sendable {
    fileprivate let vault: Vault

    /// Async core calls use the same pinned vault without exposing it to views.
    func runAsync<T: Sendable>(_ work: @escaping @Sendable (Vault) async throws -> T) async throws -> T {
        try await work(vault)
    }

    func run<T: Sendable>(_ work: @escaping @Sendable (Vault) throws -> T) async throws -> T {
        let vault = vault
        return try await AppModel.offMain { try work(vault) }
    }

    /// Flushes the WAL into the vault file (before a file copy, after bulk imports).
    /// Not cancellable: it must also run after a cancelled job.
    func checkpoint() async {
        let vault = vault
        await Task.detached(priority: .userInitiated) { try? vault.checkpoint() }.value
    }
}


@MainActor
extension AppModel {
    /// Own account/pocket matching `booking.counterpartyIban`, if any (GitHub #523).
    func counterAccount(for booking: Booking) -> Account? {
        let raw = booking.counterpartyIban.filter { !$0.isWhitespace }.uppercased()
        guard !raw.isEmpty else { return nil }
        return allAccounts.first {
            $0.id != booking.accountId &&
            $0.iban.filter({ !$0.isWhitespace }).uppercased() == raw
        }
    }

    /// Free-text note for an account (GitHub #512); synced like the account name (#980).
    func accountNote(for accountID: Int64) -> String {
        accountsByID[accountID]?.note ?? ""
    }

    func setAccountNote(_ note: String, for accountID: Int64) {
        guard let vault else { return }
        runCore { try vault.setAccountNote(accountId: accountID, note: note) }
        reloadAccounts()
    }

    /// Label of the uncategorized row, list chips and title (#597).
    var uncategorizedLabel: String {
        uncategorizedName.isEmpty ? String(localized: "Ohne Kategorie") : uncategorizedName
    }

    /// Stores the custom label; an empty text restores the default.
    func setUncategorizedName(_ name: String) {
        guard let vault else { return }
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        runCore { try vault.setSetting(key: "ui.uncategorized_name", value: trimmed) }
        uncategorizedName = trimmed
    }
}
