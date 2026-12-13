import Foundation
import GiroCrabCore

// MARK: - Print report (GitHub #53, part 2)
//
// Pure model + HTML builder for the booking printout. The sheet collects the
// options and the selected bookings; `PrintReportBuilder.html` renders them.
// HTML is printed through WebKit (macOS) / UIKit print formatters (iOS), which
// paginate and repeat table headers on every page.

/// Which bookings to print by direction of the amount.
enum PrintDirection: String, CaseIterable, Identifiable, Codable {
    case all, income, expenses
    var id: String { rawValue }

    var title: String {
        switch self {
        case .all: return String(localized: "Einnahmen und Ausgaben")
        case .income: return String(localized: "Nur Einnahmen")
        case .expenses: return String(localized: "Nur Ausgaben")
        }
    }

    func includes(_ amountCents: Int64) -> Bool {
        switch self {
        case .all: return true
        case .income: return amountCents > 0
        case .expenses: return amountCents < 0
        }
    }
}

/// Where the GiroCrab logo appears on the printout.
enum PrintLogo: String, CaseIterable, Identifiable, Codable {
    case off, header, watermark
    var id: String { rawValue }

    var title: String {
        switch self {
        case .off: return String(localized: "Kein Logo")
        case .header: return String(localized: "In der Kopfzeile")
        case .watermark: return String(localized: "Als Wasserzeichen")
        }
    }
}

/// User choices of the print dialog; remembered across launches.
struct PrintOptions: Codable, Equatable {
    var showCategory = true
    var showNote = true
    var showTotals = true
    var groupByAccount = false
    var showCurrentBalance = true
    var showDailyBalance = false
    var firstLineOnly = false
    var direction: PrintDirection = .all
    var newestFirst = true
    var logo: PrintLogo = .header
    /// Kontoauszug-Export: German dates/amounts, IBAN in the header (not persisted for print).
    var statementStyle = false

    private static let key = "print.options"

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = PrintOptions.defaults
        showCategory = try c.decodeIfPresent(Bool.self, forKey: .showCategory) ?? d.showCategory
        showNote = try c.decodeIfPresent(Bool.self, forKey: .showNote) ?? d.showNote
        showTotals = try c.decodeIfPresent(Bool.self, forKey: .showTotals) ?? d.showTotals
        groupByAccount = try c.decodeIfPresent(Bool.self, forKey: .groupByAccount) ?? d.groupByAccount
        showCurrentBalance = try c.decodeIfPresent(Bool.self, forKey: .showCurrentBalance) ?? d.showCurrentBalance
        showDailyBalance = try c.decodeIfPresent(Bool.self, forKey: .showDailyBalance) ?? d.showDailyBalance
        firstLineOnly = try c.decodeIfPresent(Bool.self, forKey: .firstLineOnly) ?? d.firstLineOnly
        direction = try c.decodeIfPresent(PrintDirection.self, forKey: .direction) ?? d.direction
        newestFirst = try c.decodeIfPresent(Bool.self, forKey: .newestFirst) ?? d.newestFirst
        logo = try c.decodeIfPresent(PrintLogo.self, forKey: .logo) ?? d.logo
        // statementStyle is export-only; never restore from print prefs
        statementStyle = false
    }

    private enum CodingKeys: String, CodingKey {
        case showCategory, showNote, showTotals, groupByAccount, showCurrentBalance
        case showDailyBalance, firstLineOnly, direction, newestFirst, logo
    }

    private static let defaults = PrintOptions()

    static func load(_ defaults: UserDefaults = AppDefaults.store) -> PrintOptions {
        guard let data = defaults.data(forKey: key),
              let o = try? JSONDecoder().decode(PrintOptions.self, from: data) else { return PrintOptions() }
        return o
    }

    func save(_ defaults: UserDefaults = AppDefaults.store) {
        if let data = try? JSONEncoder().encode(self) { defaults.set(data, forKey: Self.key) }
    }
}

/// One part of a split booking as the printout lists it (#1662).
struct PrintSplitPart: Equatable {
    let category: String
    let amountCents: Int64
    let note: String

    init(category: String = "", amountCents: Int64, note: String = "") {
        self.category = category
        self.amountCents = amountCents
        self.note = note
    }

    init(_ p: BookingPart) {
        self.category = p.categoryPath.isEmpty ? p.categoryName : p.categoryPath
        self.amountCents = p.amountCents
        self.note = p.note
    }
}

/// One booking as the printout needs it (decoupled from the UniFFI record).
struct PrintRow: Identifiable, Equatable {
    let id: Int64
    let accountId: Int64
    let accountName: String
    let date: String
    let amountCents: Int64
    let currency: String
    let counterparty: String
    let purpose: String
    let category: String
    let note: String
    /// CSV only: counterparty IBAN and tag names.
    let counterpartyIban: String
    let tagNames: [String]
    /// What the booking adds to the income / expense tiles, by the core's classification
    /// (ADR 0003: the role of the category decides, never the sign of `amountCents`);
    /// `expenseCents` is negative for spending and positive for a refund.
    let incomeCents: Int64
    let expenseCents: Int64
    /// Filtered share of a split booking when a category or scope filter narrows it (#1662);
    /// `nil` for whole bookings and unfiltered splits.
    let shownCents: Int64?
    /// Split parts in their stored order (#1662); empty for ordinary bookings.
    let parts: [PrintSplitPart]

    /// Amount counted and printed for this row: the filtered share when narrowed,
    /// otherwise the booking's full amount.
    var displayAmountCents: Int64 { shownCents ?? amountCents }

    init(id: Int64, accountId: Int64, accountName: String, date: String, amountCents: Int64,
         currency: String = "EUR", counterparty: String, purpose: String, category: String = "", note: String = "",
         counterpartyIban: String = "", tagNames: [String] = [],
         incomeCents: Int64 = 0, expenseCents: Int64 = 0,
         shownCents: Int64? = nil, parts: [PrintSplitPart] = []) {
        self.id = id; self.accountId = accountId; self.accountName = accountName; self.date = date
        self.amountCents = amountCents; self.currency = currency; self.counterparty = counterparty
        self.purpose = purpose; self.category = category; self.note = note
        self.counterpartyIban = counterpartyIban; self.tagNames = tagNames
        self.incomeCents = incomeCents; self.expenseCents = expenseCents
        self.shownCents = shownCents; self.parts = parts
    }

    /// `kpi`: the booking's `BookingKpiShare` from the core (`Vault.bookingKpiShares`).
    init(_ b: Booking, kpi: BookingKpiShare?) {
        self.init(b, incomeCents: kpi?.incomeCents ?? 0, expenseCents: kpi?.expenseCents ?? 0)
    }

    private init(_ b: Booking, incomeCents: Int64, expenseCents: Int64) {
        let name = b.merchant.name.isEmpty ? b.counterparty : b.merchant.name
        self.init(id: b.id, accountId: b.accountId, accountName: b.accountName, date: b.bookingDate,
                  amountCents: b.amountCents, currency: b.currency, counterparty: name,
                  purpose: b.cleanPurpose.isEmpty ? b.purpose : b.cleanPurpose,
                  category: b.categoryPath, note: b.note, counterpartyIban: b.counterpartyIban,
                  tagNames: b.tags.map(\.name), incomeCents: incomeCents, expenseCents: expenseCents,
                  shownCents: b.shownCents, parts: b.parts.map(PrintSplitPart.init))
    }
}

/// Account header data (name, owner, IBAN, current balance).
struct PrintAccount: Equatable {
    let id: Int64
    let name: String
    let iban: String
    let balanceCents: Int64
    let balanceDate: String
    let currency: String
    var owner: String = ""
}

struct PrintReport {
    /// Sidebar selection, e.g. "Girokonto" or "Übersicht".
    var title: String
    /// Period label, e.g. "Letzter Monat" or "15.03.2025 – 30.06.2025".
    var periodLabel: String
    /// Selected bookings (any order; the builder filters and sorts).
    var rows: [PrintRow]
    var accounts: [PrintAccount] = []
    /// End-of-day balances per account id; key 0 = all printed accounts combined.
    var dailyBalances: [Int64: [String: Int64]] = [:]
    /// Balance after each booking (key = booking id) for the CSV „Saldo“ column (#577):
    /// of its account, or the sum of the exported accounts.
    var runningBalances: [Int64: Int64] = [:]
    var generatedAt = Date()
    /// App icon as `data:image/png;base64,…`; nil = no logo available on this platform.
    var logoDataURI: String?
    /// Active list filters to name in the header (e.g. "Nur Ausgaben").
    var filterNotes: [String] = []
}

enum PrintReportBuilder {
    /// Rows after the direction filter, in print order.
    static func rows(_ rows: [PrintRow], options: PrintOptions) -> [PrintRow] {
        rows.filter { options.direction.includes($0.displayAmountCents) }
            .sorted { a, b in
                if a.date != b.date { return options.newestFirst ? a.date > b.date : a.date < b.date }
                return options.newestFirst ? a.id > b.id : a.id < b.id
            }
    }

    struct Totals: Equatable {
        var incomeCents: Int64 = 0
        var expenseCents: Int64 = 0
        /// The movement of the account: the sum of the amounts, whatever their classification.
        var netCents: Int64 = 0
    }

    /// ISO code of a row's currency; an empty one means EUR.
    static func code(_ r: PrintRow) -> String { r.currency.isEmpty ? "EUR" : r.currency }

    /// Income and expenses in `currency` only (#569), from the KPI share the core gives each row.
    static func totals(_ rows: [PrintRow], currency: String) -> Totals {
        var t = Totals()
        for r in rows where Self.code(r) == currency {
            t.incomeCents += r.incomeCents
            t.expenseCents += r.expenseCents
            t.netCents += r.displayAmountCents
        }
        return t
    }

    /// The currencies of `rows` other than `primary` (#569), by code, with the sum of their
    /// amounts (like the „Summe“ line of the primary currency); a currency summing to zero is
    /// left out.
    static func extraCurrencies(_ rows: [PrintRow], primary: String) -> [(currency: String, netCents: Int64)] {
        var nets: [String: Int64] = [:]
        for r in rows where Self.code(r) != primary {
            nets[Self.code(r), default: 0] += r.displayAmountCents
        }
        return nets.filter { $0.value != 0 }
            .map { (currency: $0.key, netCents: $0.value) }
            .sorted { $0.currency < $1.currency }
    }

    /// "Letzter Monat · Nur Ausgaben · 25 Buchungen": a filtered printout says what it leaves out.
    static func metaLine(_ report: PrintReport, options: PrintOptions, count: Int) -> String {
        var parts = [report.periodLabel]
        var notes = report.filterNotes
        if options.direction != .all { notes.append(options.direction.title) }
        for n in notes where !parts.contains(n) { parts.append(n) }
        parts.append(String(localized: "\(count) Buchungen"))
        return parts.joined(separator: " · ")
    }

    /// "Erstellt am 11.11.2026 um 21:45 Uhr" – Umsatzliste omits the time.
    static func createdLine(_ date: Date, statementStyle: Bool = false) -> String {
        if statementStyle {
            return String(localized: "Erstellt am \(statementDate(DateText.iso(date)))")
        }
        let day = DateText.medium(DateText.iso(date))
        let time = date.formatted(date: .omitted, time: .shortened)
        return String(localized: "Erstellt am \(day) um \(time) Uhr")
    }

    /// Fixed German day for export PDFs (independent of system locale).
    static func statementDate(_ iso: String) -> String {
        guard let d = DateText.date(iso) else { return iso }
        let f = DateFormatter()
        f.locale = Locale(identifier: "de_DE")
        f.dateFormat = "dd.MM.yyyy"
        return f.string(from: d)
    }

    static func statementMoney(_ cents: Int64, currency code: String) -> String {
        let f = NumberFormatter()
        f.numberStyle = .currency
        f.locale = Locale(identifier: "de_DE")
        f.currencyCode = code
        let s = f.string(from: (Decimal(cents) / 100) as NSDecimalNumber) ?? Money.format(cents, currency: code)
        return s.replacingOccurrences(of: "-", with: "−")
    }

    /// Opening balance at the start of the first booking day (from end-of-day history).
    static func openingBalance(rows: [PrintRow], endOfDay: [String: Int64]) -> (date: String, cents: Int64)? {
        guard let first = rows.map(\.date).filter({ !$0.isEmpty }).min() else { return nil }
        let sumFirst = rows.filter { $0.date == first }.reduce(Int64(0)) { $0 + $1.amountCents }
        if let eod = endOfDay[first] { return (first, eod - sumFirst) }
        if let d = DateText.date(first),
           let prev = Calendar(identifier: .gregorian).date(byAdding: .day, value: -1, to: d) {
            let prevISO = DateText.iso(prev)
            if let eod = endOfDay[prevISO] { return (first, eod) }
        }
        return (first, 0)
    }

    /// Closing balance = end-of-day on the last booking day (or opening + sum).
    static func closingBalance(rows: [PrintRow], endOfDay: [String: Int64]) -> (date: String, cents: Int64)? {
        guard let last = rows.map(\.date).filter({ !$0.isEmpty }).max() else { return nil }
        if let eod = endOfDay[last] { return (last, eod) }
        if let open = openingBalance(rows: rows, endOfDay: endOfDay) {
            return (last, open.cents + rows.reduce(Int64(0)) { $0 + $1.amountCents })
        }
        return nil
    }

    /// Payment reference as printed; empty when it only repeats the payee.
    static func displayPurpose(_ r: PrintRow, firstLineOnly: Bool) -> String {
        let p = (firstLineOnly ? firstLine(r.purpose) : r.purpose).trimmingCharacters(in: .whitespacesAndNewlines)
        let party = r.counterparty.trimmingCharacters(in: .whitespacesAndNewlines)
        return p.compare(party, options: [.caseInsensitive, .diacriticInsensitive]) == .orderedSame ? "" : p
    }

    /// First line of the payment reference ("Verwendungszweck").
    static func firstLine(_ s: String) -> String {
        s.split(whereSeparator: \.isNewline).first.map { String($0).trimmingCharacters(in: .whitespaces) } ?? ""
    }

    /// Paper size in millimetres (portrait); the paginator lays out pages of this size.
    struct Paper: Equatable {
        var widthMM: Double
        var heightMM: Double
        static let a4 = Paper(widthMM: 210, heightMM: 297)

        /// "A4 · Hochformat", or the size in mm for other papers.
        var label: String {
            let short = min(widthMM, heightMM), long = max(widthMM, heightMM)
            let known: [(String, Double, Double)] = [("A4", 210, 297), ("A5", 148, 210), ("A3", 297, 420),
                                                     ("US Letter", 215.9, 279.4), ("US Legal", 215.9, 355.6)]
            let name = known.first { abs($0.1 - short) < 1.5 && abs($0.2 - long) < 1.5 }?.0
                ?? "\(Int(short.rounded())) × \(Int(long.rounded())) mm"
            let orientation = widthMM > heightMM ? String(localized: "Querformat") : String(localized: "Hochformat")
            return "\(name) · \(orientation)"
        }
    }

    static func html(_ report: PrintReport, options: PrintOptions, paper: Paper = .a4) -> String {
        let printed = rows(report.rows, options: options)
        let groups: [(account: Int64?, rows: [PrintRow])]
        if options.groupByAccount {
            var order: [Int64] = []
            var byAccount: [Int64: [PrintRow]] = [:]
            for r in printed {
                if byAccount[r.accountId] == nil { order.append(r.accountId) }
                byAccount[r.accountId, default: []].append(r)
            }
            // stable, readable order: by account name
            order.sort { (byAccount[$0]?.first?.accountName ?? "") < (byAccount[$1]?.first?.accountName ?? "") }
            groups = order.map { ($0, byAccount[$0] ?? []) }
        } else {
            groups = [(nil, printed)]
        }
        let showAccountColumn = !options.groupByAccount && Set(printed.map(\.accountId)).count > 1
        let currency = printed.first.map(Self.code) ?? "EUR"

        let bodyClass = options.statementStyle ? "statement" : ""
        var h = """
        <!doctype html><html lang="\(esc(Locale.current.language.languageCode?.identifier ?? "de"))"><head><meta charset="utf-8">
        <title>\(esc(report.title))</title><style>\(assets.css)</style></head><body class="\(bodyClass)">
        <div id="flow">
        """
        let logo = report.logoDataURI.map(esc)
        if options.logo == .watermark, let logo {
            h += "<img class=\"watermark\" src=\"\(logo)\" alt=\"\">"
        }
        h += "<header>"
        if options.logo == .header, let logo {
            h += "<img class=\"logo\" src=\"\(logo)\" alt=\"GiroCrab\">"
        }
        if options.statementStyle {
            h += statementHeader(report, printed: printed, options: options)
        } else {
            h += """
            <h1>\(esc(report.title))</h1>
            <p class="meta">\(esc(metaLine(report, options: options, count: printed.count)))</p>
            <p class="meta">\(esc(createdLine(report.generatedAt)))</p>
            """
            h += accountSummary(report, groups: groups, options: options)
        }
        h += "</header>"

        if printed.isEmpty {
            h += "<p class=\"empty\">\(esc(String(localized: "Keine Buchungen ausgewählt.")))</p>"
        }
        for g in groups where !g.rows.isEmpty {
            let account = g.account.flatMap { id in report.accounts.first { $0.id == id } }
            h += "<section>"
            if options.groupByAccount {
                let name = account?.name ?? g.rows.first?.accountName ?? ""
                // Single-account Umsatzliste already titles the account in h1.
                if !(options.statementStyle && groups.count == 1) {
                    h += "<h2>\(esc(name))"
                    if let iban = account?.iban, !iban.isEmpty {
                        let shown = options.statementStyle ? formatIBAN(iban) : iban
                        h += " <span class=\"iban\">\(esc(shown))</span>"
                    }
                    h += "</h2>"
                    if options.statementStyle {
                        h += periodBalanceBlock(
                            rows: g.rows,
                            endOfDay: report.dailyBalances[g.account ?? account?.id ?? 0] ?? [:],
                            currency: g.rows.first.map(Self.code) ?? currency
                        )
                    }
                }
            }
            let balances = options.showDailyBalance ? report.dailyBalances[g.account ?? 0] : nil
            h += table(g.rows, options: options, showAccount: showAccountColumn, balances: balances,
                       combinedBalance: showAccountColumn)
            if options.showTotals && !options.statementStyle && options.groupByAccount && groups.count > 1 {
                let groupCurrency = g.rows.first.map(Self.code) ?? currency
                h += totalsBlock(totals(g.rows, currency: groupCurrency), currency: groupCurrency,
                                 label: String(localized: "Summe Konto"), rows: g.rows)
            }
            h += "</section>"
        }
        if options.showTotals && !options.statementStyle && !printed.isEmpty {
            h += totalsBlock(totals(printed, currency: currency), currency: currency,
                             label: String(localized: "Summe"), rows: printed)
        }
        h += "</div>"
        h += "<script>\(paginator(report: report, options: options, paper: paper))</script>"
        h += "</body></html>"
        return h
    }

    /// Account name, owner, IBAN, date range, opening/closing for the Umsatzliste.
    private static func statementHeader(_ report: PrintReport, printed: [PrintRow], options: PrintOptions) -> String {
        let ids = Set(printed.map(\.accountId))
        let accounts = report.accounts.filter { ids.contains($0.id) }.sorted { $0.name < $1.name }
        var h = "<h1>\(esc(report.title))</h1>"
        if accounts.count == 1, let a = accounts.first {
            if !a.owner.isEmpty {
                h += "<p class=\"owner\">\(esc(a.owner))</p>"
            }
            if !a.iban.isEmpty {
                h += "<p class=\"iban-line\">\(esc(formatIBAN(a.iban)))</p>"
            }
        }
        var meta = report.periodLabel
        if options.direction != .all { meta += " · \(options.direction.title)" }
        for n in report.filterNotes where !meta.contains(n) { meta += " · \(n)" }
        meta += " · " + String(localized: "\(printed.count) Umsätze")
        h += "<p class=\"meta\">\(esc(meta))</p>"
        if accounts.count == 1, let a = accounts.first {
            let eod = report.dailyBalances[a.id] ?? report.dailyBalances[0] ?? [:]
            h += periodBalanceBlock(rows: printed, endOfDay: eod, currency: a.currency)
        } else if accounts.count > 1, !options.groupByAccount {
            let eod = report.dailyBalances[0] ?? [:]
            h += periodBalanceBlock(rows: printed, endOfDay: eod, currency: printed.first.map(Self.code) ?? "EUR")
        }
        return h
    }

    /// Anfangssaldo | Endsaldo side by side; labels, dates and amounts share one baseline each.
    private static func periodBalanceBlock(rows: [PrintRow], endOfDay: [String: Int64], currency: String) -> String {
        guard let open = openingBalance(rows: rows, endOfDay: endOfDay),
              let close = closingBalance(rows: rows, endOfDay: endOfDay) else { return "" }
        return """
        <div class="period-balances">
          <div class="bal">
            <div class="bal-label">\(esc(String(localized: "Anfangssaldo")))</div>
            <div class="bal-date">\(esc(statementDate(open.date)))</div>
            <div class="bal-amount">\(esc(statementMoney(open.cents, currency: currency)))</div>
          </div>
          <div class="bal">
            <div class="bal-label">\(esc(String(localized: "Endsaldo")))</div>
            <div class="bal-date">\(esc(statementDate(close.date)))</div>
            <div class="bal-amount">\(esc(statementMoney(close.cents, currency: currency)))</div>
          </div>
        </div>
        """
    }

    /// Lays the flowing report out into fixed pages (WebKit neither repeats table
    /// headers nor keeps table rows together when printing). Without script the
    /// plain flowing document still prints.
    private static func paginator(report: PrintReport, options: PrintOptions, paper: Paper) -> String {
        let footerLeft = options.statementStyle
            ? createdLine(report.generatedAt, statementStyle: true)
            : "\(report.title) · \(report.periodLabel)"
        let footerMid = options.statementStyle ? "\(report.title) · \(report.periodLabel)" : ""
        let pageOf = String(localized: "Seite \("{p}") von \("{n}")")
        let bodyClass = options.statementStyle ? "paged statement" : "paged"
        return """
        (function(){
        var W=\(paper.widthMM), H=\(paper.heightMM), FOOTER=\(jsString(footerLeft)), FOOTERMID=\(jsString(footerMid)), BODYCLASS=\(jsString(bodyClass)), PAGEOF=\(jsString(pageOf));
        \(assets.paginator)
        """
    }

    /// JSON string literal that is safe inside a <script> element.
    static func jsString(_ s: String) -> String {
        let data = (try? JSONSerialization.data(withJSONObject: [s])) ?? Data("[\"\"]".utf8)
        let array = String(decoding: data, as: UTF8.self)
        return String(array.dropFirst().dropLast()).replacingOccurrences(of: "</", with: "<\\/")
    }

    // MARK: - Pieces

    private static func accountSummary(_ report: PrintReport, groups: [(account: Int64?, rows: [PrintRow])],
                                       options: PrintOptions) -> String {
        guard options.showCurrentBalance else { return "" }
        let ids = Set(report.rows.map(\.accountId))
        let accounts = report.accounts.filter { ids.contains($0.id) }.sorted { $0.name < $1.name }
        guard !accounts.isEmpty else { return "" }
        var h = "<ul class=\"balances\">"
        for a in accounts {
            h += "<li><span class=\"name\">\(esc(a.name))</span>"
            h += " <span class=\"value\">\(esc(Money.format(a.balanceCents, currency: a.currency)))</span>"
            h += " <span class=\"asof\">\(esc(String(localized: "Kontostand am \(DateText.medium(a.balanceDate))")))</span></li>"
        }
        h += "</ul>"
        return h
    }

    private static func table(_ rows: [PrintRow], options: PrintOptions, showAccount: Bool, balances: [String: Int64]?,
                              combinedBalance: Bool = false) -> String {
        func day(_ iso: String) -> String {
            options.statementStyle ? statementDate(iso) : DateText.medium(iso)
        }
        func money(_ cents: Int64, currency: String) -> String {
            options.statementStyle ? statementMoney(cents, currency: currency) : Money.format(cents, currency: currency)
        }
        var h = "<table class=\"bookings\"><thead><tr>"
        h += "<th class=\"date\">\(esc(String(localized: "Datum")))</th>"
        if showAccount { h += "<th>\(esc(String(localized: "Konto")))</th>" }
        h += "<th>\(esc(String(localized: "Empfänger / Verwendungszweck")))</th>"
        if options.showCategory { h += "<th>\(esc(String(localized: "Kategorie")))</th>" }
        h += "<th class=\"amount\">\(esc(String(localized: "Betrag")))</th>"
        if balances != nil {
            let label = combinedBalance ? String(localized: "Tagessaldo (alle Konten)") : String(localized: "Tagessaldo")
            h += "<th class=\"amount\">\(esc(label))</th>"
        }
        h += "</tr></thead><tbody>"
        for (i, r) in rows.enumerated() {
            let showParts = r.shownCents == nil && !r.parts.isEmpty && (options.showCategory || options.showNote)
            h += showParts ? "<tr class=\"split-booking\">" : "<tr>"
            h += "<td class=\"date\">\(esc(day(r.date)))</td>"
            if showAccount { h += "<td>\(esc(r.accountName))</td>" }
            let purpose = displayPurpose(r, firstLineOnly: options.firstLineOnly)
            h += "<td><div class=\"party\">\(esc(r.counterparty))</div>"
            if !purpose.isEmpty { h += "<div class=\"purpose\">\(esc(purpose).replacingOccurrences(of: "\n", with: "<br>"))</div>" }
            if options.showNote && !r.note.isEmpty { h += "<div class=\"note\">\(esc(r.note))</div>" }
            h += "</td>"
            if options.showCategory { h += "<td class=\"category\">\(esc(r.category))</td>" }
            h += "<td class=\"amount\">\(esc(money(r.displayAmountCents, currency: r.currency)))"
            if r.shownCents != nil {
                let whole = money(r.amountCents, currency: r.currency)
                h += "<div class=\"split-of\">\(esc(String(localized: "von \(whole)")))</div>"
            }
            h += "</td>"
            if let balances {
                // End-of-day balance on the day's row closest to the end of that day.
                let next = i + 1 < rows.count ? rows[i + 1].date : nil
                let prev = i > 0 ? rows[i - 1].date : nil
                let edge = options.newestFirst ? prev != r.date : next != r.date
                let value = edge ? balances[r.date].map { money($0, currency: r.currency) } ?? "" : ""
                h += "<td class=\"amount balance\">\(esc(value))</td>"
            }
            h += "</tr>"
            if showParts {
                for (pi, p) in r.parts.enumerated() {
                    let cls = pi + 1 == r.parts.count ? "split-part split-part-last" : "split-part"
                    h += "<tr class=\"\(cls)\"><td class=\"date\"></td>"
                    if showAccount { h += "<td></td>" }
                    let partNote = options.showNote ? p.note.trimmingCharacters(in: .whitespacesAndNewlines) : ""
                    h += "<td class=\"split-detail\">"
                    if !partNote.isEmpty {
                        h += "<div class=\"note\">\(esc(partNote).replacingOccurrences(of: "\n", with: "<br>"))</div>"
                    }
                    h += "</td>"
                    if options.showCategory {
                        let cat = p.category.isEmpty ? String(localized: "Ohne Kategorie") : p.category
                        h += "<td class=\"category\">\(esc(cat))</td>"
                    }
                    h += "<td class=\"amount\">\(esc(money(p.amountCents, currency: r.currency)))</td>"
                    if balances != nil { h += "<td class=\"amount balance\"></td>" }
                    h += "</tr>"
                }
            }
        }
        h += "</tbody></table>"
        return h
    }

    private static func totalsBlock(_ t: Totals, currency: String, label: String, rows: [PrintRow]) -> String {
        var extra = ""
        for c in extraCurrencies(rows, primary: currency) {
            extra += "<tr><td>\(esc(String(localized: "Zusätzlich: \(c.currency)")))</td><td class=\"amount\">\(esc(Money.format(c.netCents, currency: c.currency)))</td></tr>\n"
        }
        return """
        <table class="totals"><tbody>
        <tr><td>\(esc(String(localized: "Einnahmen")))</td><td class="amount">\(esc(Money.format(t.incomeCents, currency: currency)))</td></tr>
        <tr><td>\(esc(String(localized: "Ausgaben")))</td><td class="amount">\(esc(Money.format(t.expenseCents, currency: currency)))</td></tr>
        \(extra)<tr class="net"><td>\(esc(label))</td><td class="amount">\(esc(Money.format(t.netCents, currency: currency)))</td></tr>
        </tbody></table>
        """
    }

    /// Escapes for HTML and XML text/attributes. Drops what XML 1.0 forbids (control
    /// characters below U+0020 except tab, LF, CR; U+FFFE/U+FFFF), so bank texts with
    /// stray control bytes still give a well-formed CAMT.053 file.
    static func esc(_ s: String) -> String {
        var out = String.UnicodeScalarView()
        for u in s.unicodeScalars {
            switch u {
            case "&": out.append(contentsOf: "&amp;".unicodeScalars)
            case "<": out.append(contentsOf: "&lt;".unicodeScalars)
            case ">": out.append(contentsOf: "&gt;".unicodeScalars)
            case "\"": out.append(contentsOf: "&quot;".unicodeScalars)
            case "'": out.append(contentsOf: "&#39;".unicodeScalars)
            case "\t", "\n", "\r": out.append(u)
            default:
                if u.value < 0x20 || u.value == 0xFFFE || u.value == 0xFFFF { continue }
                out.append(u)
            }
        }
        return String(out)
    }

    /// Stylesheet and paginator script, shared with the other platforms (#3066).
    private static let assets = printReportAssets()
}
