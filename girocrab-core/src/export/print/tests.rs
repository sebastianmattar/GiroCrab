use super::format::{day, first_line, iban_groups, js_string, money, same_text};
use super::html::{display_purpose, extra_currencies, printed_rows, totals};
use super::*;
use crate::i18n::{Lang, with_language};

fn row(
    id: i64,
    account_id: i64,
    account_name: &str,
    date: &str,
    amount_cents: i64,
    counterparty: &str,
    purpose: &str,
) -> PrintReportRow {
    PrintReportRow {
        id,
        account_id,
        account_name: account_name.into(),
        date: date.into(),
        amount_cents,
        currency: "EUR".into(),
        counterparty: counterparty.into(),
        purpose: purpose.into(),
        ..Default::default()
    }
}

fn part(category_path: &str, amount_cents: i64, note: &str) -> BookingPart {
    BookingPart {
        uuid: String::new(),
        category_id: None,
        category_name: String::new(),
        category_color_hex: String::new(),
        category_symbol: String::new(),
        amount_cents,
        note: note.into(),
        loan_account_id: None,
        loan_account_name: String::new(),
        category_path: category_path.into(),
    }
}

/// The three bookings of the Swift tests.
fn rows() -> Vec<PrintReportRow> {
    vec![
        PrintReportRow {
            category: "Einkommen".into(),
            income_cents: 250_000,
            ..row(
                1,
                10,
                "Giro",
                "2025-03-01",
                250_000,
                "Arbeitgeber",
                "Gehalt März\nPersonalnummer 42",
            )
        },
        PrintReportRow {
            category: "Lebensmittel".into(),
            note: "Wocheneinkauf".into(),
            expense_cents: -4_599,
            ..row(
                2,
                10,
                "Giro",
                "2025-03-02",
                -4_599,
                "Supermarkt <Nord>",
                "Einkauf",
            )
        },
        PrintReportRow {
            expense_cents: -1_200,
            ..row(
                3,
                20,
                "Kreditkarte",
                "2025-03-02",
                -1_200,
                "Café",
                "Kartenzahlung",
            )
        },
    ]
}

fn report(rows: Vec<PrintReportRow>) -> PrintReportData {
    PrintReportData {
        title: "Übersicht".into(),
        period_label: "März 2025".into(),
        rows,
        accounts: vec![
            PrintReportAccount {
                id: 10,
                name: "Giro".into(),
                iban: "DE02120300000000202051".into(),
                balance_cents: 1_000_000,
                balance_date: "2025-03-31".into(),
                currency: "EUR".into(),
                owner: String::new(),
            },
            PrintReportAccount {
                id: 20,
                name: "Kreditkarte".into(),
                iban: String::new(),
                balance_cents: -1_200,
                balance_date: "2025-03-31".into(),
                currency: "EUR".into(),
                owner: String::new(),
            },
        ],
        generated_date: "2026-11-11".into(),
        generated_time: "21:45".into(),
        ..Default::default()
    }
}

fn html(report: &PrintReportData, options: &PrintReportOptions) -> String {
    render_print_report(
        report,
        options,
        &PrintReportPaper::default(),
        &PrintReportFormat::german(),
    )
}

fn eur(cents: i64) -> String {
    money(cents, "EUR", &PrintReportFormat::german())
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

fn english_us() -> PrintReportFormat {
    PrintReportFormat {
        decimal_separator: ".".into(),
        grouping_separator: ",".into(),
        symbol_before: true,
        symbol_separator: String::new(),
        date_pattern: "MM/dd/yyyy".into(),
        language: "en".into(),
    }
}

#[test]
fn assets_hold_the_stylesheet_and_the_paginator_body() {
    let a = print_report_assets();
    assert!(a.css.starts_with("@page { margin: 16mm 14mm; }"));
    assert!(a.css.contains(".page-footer {"));
    assert!(a.css.contains("body.statement .page-footer"));
    assert!(a.css.ends_with('}'));
    assert!(
        a.paginator
            .starts_with("var flow=document.getElementById('flow');")
    );
    assert!(!a.paginator.lines().any(|l| l.starts_with("var W=")));
    assert!(a.paginator.ends_with("})();"));
    // No Swift string interpolation left over from the old Swift copy.
    assert!(!a.css.contains("\\(") && !a.paginator.contains("\\("));
}

#[test]
fn direction_filter_and_sort_order() {
    let rows = rows();
    let ids = |o: &PrintReportOptions| -> Vec<i64> {
        printed_rows(&rows, o).iter().map(|r| r.id).collect()
    };
    let mut o = PrintReportOptions::default();
    assert_eq!(ids(&o), [3, 2, 1]);
    o.newest_first = false;
    assert_eq!(ids(&o), [1, 2, 3]);
    o.direction = PrintReportDirection::Income;
    assert_eq!(ids(&o), [1]);
    o.direction = PrintReportDirection::Expenses;
    assert_eq!(ids(&o), [2, 3]);
}

#[test]
fn totals_sum_the_kpi_shares() {
    let rows = rows();
    let all: Vec<&PrintReportRow> = rows.iter().collect();
    let t = totals(&all, "EUR");
    assert_eq!(
        (t.income_cents, t.expense_cents, t.net_cents),
        (250_000, -5_799, 244_201)
    );
}

/// ADR 0003: the totals take the KPI share (role of the category), never the sign of
/// the amount; and never add currencies (#569).
#[test]
fn totals_follow_the_role_not_the_sign() {
    let refund = PrintReportRow {
        category: "Lebensmittel".into(),
        expense_cents: 300,
        ..row(9, 10, "Giro", "2025-03-03", 300, "Shop", "Gutschrift")
    };
    let usd = PrintReportRow {
        currency: "USD".into(),
        expense_cents: -900,
        ..row(4, 30, "Karte", "2025-03-04", -900, "Shop", "")
    };
    let mut all = vec![refund];
    all.extend(rows());
    let refs: Vec<&PrintReportRow> = all.iter().collect();
    let t = totals(&refs, "EUR");
    assert_eq!(
        (t.income_cents, t.expense_cents, t.net_cents),
        (250_000, -5_499, 244_501)
    );
    assert_eq!(totals(&refs, "USD").net_cents, 0);
    let mut with_usd = refs.clone();
    with_usd.push(&usd);
    let u = totals(&with_usd, "USD");
    assert_eq!(
        (u.income_cents, u.expense_cents, u.net_cents),
        (0, -900, -900)
    );
    let e = totals(&with_usd, "EUR");
    assert_eq!(
        (e.income_cents, e.expense_cents, e.net_cents),
        (250_000, -5_499, 244_501)
    );
    // An empty currency is EUR.
    let blank = PrintReportRow {
        currency: String::new(),
        income_cents: 7,
        ..row(5, 10, "G", "2025-03-05", 7, "X", "")
    };
    assert_eq!(totals(&[&blank], "EUR").income_cents, 7);
}

/// #569: the totals block names every other currency in its own line.
#[test]
fn totals_block_names_other_currencies() {
    let usd = PrintReportRow {
        currency: "USD".into(),
        expense_cents: -900,
        ..row(4, 30, "Karte", "2025-03-01", -900, "Shop", "")
    };
    let o = PrintReportOptions {
        group_by_account: true,
        ..Default::default()
    };
    let mut all = rows();
    all.push(usd.clone());
    let h = html(&report(all), &o);
    // In the block for all only: each account's block holds one currency.
    assert_eq!(count(&h, "Zusätzlich: USD"), 1);
    let line = format!(
        "Zusätzlich: USD</td><td class=\"amount\">{}</td></tr>",
        money(-900, "USD", &PrintReportFormat::german())
    );
    assert!(h.contains(&line));
    // A currency that adds nothing is not named.
    let back = PrintReportRow {
        currency: "USD".into(),
        income_cents: 900,
        ..row(5, 30, "Karte", "2025-03-05", 900, "Shop", "")
    };
    assert!(!html(&report(vec![usd, back]), &o).contains("Zusätzlich"));
}

#[test]
fn html_escapes_and_honours_options() {
    let o = PrintReportOptions {
        show_category: false,
        show_note: false,
        first_line_only: true,
        ..Default::default()
    };
    let h = html(&report(rows()), &o);
    assert!(h.contains("Supermarkt &lt;Nord&gt;"));
    assert!(!h.contains("<Nord>"));
    assert!(h.contains("Gehalt März"));
    assert!(!h.contains("Personalnummer"));
    assert!(!h.contains("Wocheneinkauf"));
    assert!(!h.contains("Lebensmittel"));
    // Without the option the whole reference prints, its lines joined by <br>.
    let full = html(&report(rows()), &PrintReportOptions::default());
    assert!(full.contains("<div class=\"purpose\">Gehalt März<br>Personalnummer 42</div>"));
}

#[test]
fn group_by_account_adds_sections_per_account() {
    let mut o = PrintReportOptions {
        group_by_account: true,
        ..Default::default()
    };
    let h = html(&report(rows()), &o);
    assert_eq!(count(&h, "<h2>"), 2);
    assert!(h.contains("DE02120300000000202051"));
    // Sections by account name, each with its own total.
    assert!(h.find("<h2>Giro").unwrap() < h.find("<h2>Kreditkarte").unwrap());
    assert_eq!(count(&h, "Summe Konto"), 2);
    o.group_by_account = false;
    let flat = html(&report(rows()), &o);
    assert_eq!(count(&flat, "<h2>"), 0);
    // Several accounts in one table get the account column.
    assert!(flat.contains("<th>Konto</th>"));
}

#[test]
fn daily_balance_once_per_day() {
    let o = PrintReportOptions {
        show_daily_balance: true,
        ..Default::default()
    };
    let mut r = report(rows());
    r.daily_balances = HashMap::from([(
        0,
        HashMap::from([
            ("2025-03-01".to_string(), 777_701),
            ("2025-03-02".to_string(), 777_702),
        ]),
    )]);
    let h = html(&r, &o);
    // Two bookings on 2025-03-02, but its end-of-day balance is printed once.
    assert_eq!(count(&h, &eur(777_702)), 1);
    assert_eq!(count(&h, &eur(777_701)), 1);
    // Newest first: on the day's first row (the end of that day).
    let first_row = h.find("<tbody><tr>").unwrap();
    let first_end = first_row + h[first_row..].find("</tr>").unwrap();
    assert!(h[first_row..first_end].contains(&eur(777_702)));
}

#[test]
fn purpose_that_repeats_the_payee_is_dropped() {
    let r = row(
        9,
        10,
        "Giro",
        "2025-03-03",
        -30_000,
        "Tagesgeld Übertrag",
        "tagesgeld übertrag",
    );
    assert_eq!(display_purpose(&r, false), "");
    let accents = row(9, 10, "Giro", "2025-03-03", -1, " Café ", "CAFE\n");
    assert_eq!(display_purpose(&accents, false), "");
    assert_eq!(display_purpose(&rows()[1], false), "Einkauf");
}

#[test]
fn created_line_has_date_and_time() {
    let h = html(&report(rows()), &PrintReportOptions::default());
    assert!(h.contains("<p class=\"meta\">Erstellt am 11.11.2026 um 21:45 Uhr</p>"));
    let en = with_language(Lang::En, || {
        render_print_report(
            &report(rows()),
            &PrintReportOptions::default(),
            &PrintReportPaper::default(),
            &english_us(),
        )
    });
    assert!(en.contains("<p class=\"meta\">Created on 11/11/2026 at 21:45</p>"));
}

#[test]
fn paginator_logo_placement_and_paper() {
    let mut r = report(rows());
    r.logo_url = Some("data:image/png;base64,AAAA".into());
    let mut o = PrintReportOptions::default();
    let paper = PrintReportPaper {
        width_mm: 216.0,
        height_mm: 279.0,
    };
    let h = render_print_report(&r, &o, &paper, &PrintReportFormat::german());
    assert!(h.contains("class=\"logo\""));
    assert!(!h.contains("class=\"watermark\""));
    assert!(h.contains("var W=216.0, H=279.0"));
    assert!(h.contains(
        "<script>(function(){\nvar W=216.0, H=279.0, FOOTER=\"Übersicht · März 2025\", FOOTERMID=\"\", BODYCLASS=\"paged\", PAGEOF=\"Seite {p} von {n}\";\nvar flow="
    ));
    assert!(h.ends_with("})();</script></body></html>"));
    let letter = PrintReportPaper {
        width_mm: 279.4,
        height_mm: 215.9,
    };
    assert!(
        render_print_report(&r, &o, &letter, &PrintReportFormat::german())
            .contains("var W=279.4, H=215.9")
    );
    o.logo = PrintReportLogo::Watermark;
    let h = html(&r, &o);
    assert!(h.contains("<img class=\"watermark\" src=\"data:image/png;base64,AAAA\" alt=\"\">"));
    assert!(!h.contains("class=\"logo\""));
    o.logo = PrintReportLogo::Off;
    assert!(!html(&r, &o).contains("data:image/png"));
    // No logo available: none printed.
    r.logo_url = None;
    o.logo = PrintReportLogo::Header;
    assert!(!html(&r, &o).contains("<img"));
}

#[test]
fn script_strings_cannot_close_the_script() {
    assert!(!js_string("Konto </script><b>").contains("</"));
    for text in ["<!--<script>", "</script>"] {
        assert!(!js_string(text).contains('<'), "{text}");
    }
    assert_eq!(js_string("<!--<script>"), "\"\\u003c!--\\u003cscript>\"");
    assert_eq!(
        js_string("a/b \"q\" \\ \n\r\t\u{8}\u{c}\u{1}\u{1f} ä"),
        "\"a\\/b \\\"q\\\" \\\\ \\n\\r\\t\\b\\f\\u0001\\u001f ä\""
    );
    let mut r = report(rows());
    r.title = "Konto </script><b>".into();
    let h = html(&r, &PrintReportOptions::default());
    assert_eq!(count(&h, "</script>"), 1);
    r.title = "<!--<script>".into();
    let h = html(&r, &PrintReportOptions::default());
    assert_eq!(count(&h, "<script>"), 1);
    assert_eq!(count(&h, "</script>"), 1);
}

#[test]
fn daily_balance_header_says_all_accounts_when_combined() {
    let mut o = PrintReportOptions {
        show_daily_balance: true,
        ..Default::default()
    };
    let mut r = report(rows());
    r.daily_balances = HashMap::from([
        (0, HashMap::new()),
        (10, HashMap::new()),
        (20, HashMap::new()),
    ]);
    assert!(html(&r, &o).contains("Tagessaldo (alle Konten)"));
    o.group_by_account = true;
    let grouped = html(&r, &o);
    assert!(!grouped.contains("Tagessaldo (alle Konten)"));
    assert!(grouped.contains(">Tagessaldo<"));
    // Without balances for the printed key there is no column.
    r.daily_balances.clear();
    assert!(!html(&r, &o).contains("Tagessaldo"));
}

#[test]
fn header_names_the_direction_filter() {
    let meta = |r: &PrintReportData, o: &PrintReportOptions| {
        let h = html(r, o);
        let start = h.find("<p class=\"meta\">").unwrap() + "<p class=\"meta\">".len();
        h[start..start + h[start..].find("</p>").unwrap()].to_string()
    };
    let mut o = PrintReportOptions::default();
    assert_eq!(meta(&report(rows()), &o), "März 2025 · 3 Buchungen");
    o.direction = PrintReportDirection::Expenses;
    assert_eq!(
        meta(&report(rows()), &o),
        "März 2025 · Nur Ausgaben · 2 Buchungen"
    );
    // Named once, even when list filter and print option agree.
    let mut r = report(rows());
    r.filter_notes = vec!["Nur Ausgaben".into(), "Suche: Café".into()];
    assert_eq!(
        meta(&r, &o),
        "März 2025 · Nur Ausgaben · Suche: Café · 2 Buchungen"
    );
    // One booking: singular.
    o.direction = PrintReportDirection::Income;
    assert_eq!(
        meta(&report(rows()), &o),
        "März 2025 · Nur Einnahmen · 1 Buchung"
    );
}

#[test]
fn empty_selection() {
    let h = html(&report(vec![]), &PrintReportOptions::default());
    assert!(h.contains("<p class=\"empty\">Keine Buchungen ausgewählt.</p>"));
    assert!(!h.contains("<section>"));
    assert!(!h.contains("class=\"totals\""));
    assert!(h.contains("0 Buchungen"));
}

#[test]
fn account_summary_lists_the_balances() {
    let h = html(&report(rows()), &PrintReportOptions::default());
    assert!(h.contains(&format!(
        "<ul class=\"balances\"><li><span class=\"name\">Giro</span> <span class=\"value\">{}</span> <span class=\"asof\">Kontostand am 31.03.2025</span></li>",
        eur(1_000_000)
    )));
    let o = PrintReportOptions {
        show_current_balance: false,
        ..Default::default()
    };
    assert!(!html(&report(rows()), &o).contains("class=\"balances\""));
}

/// #1662: an unfiltered split booking keeps one row and lists its parts underneath,
/// honouring `show_category` and `show_note`.
#[test]
fn split_booking_renders_part_rows_and_honours_options() {
    let split = PrintReportRow {
        category: "Lebensmittel".into(),
        expense_cents: -5_000,
        parts: vec![
            part("Alltag › Lebensmittel", -5_000, "Obst <frisch>"),
            part("", -10_000, "Bargeld"),
        ],
        ..row(
            42,
            10,
            "Giro",
            "2025-03-05",
            -15_000,
            "Supermarkt",
            "Kartenzahlung",
        )
    };
    let mut o = PrintReportOptions::default();
    let h = html(&report(vec![split.clone()]), &o);
    assert!(h.contains("<tr class=\"split-booking\">"));
    assert!(h.contains("<tr class=\"split-part\">"));
    assert!(h.contains("<tr class=\"split-part split-part-last\">"));
    assert!(h.contains("Alltag › Lebensmittel"));
    assert!(h.contains("Ohne Kategorie"));
    assert!(h.contains("Obst &lt;frisch&gt;"));
    assert!(!h.contains("<frisch>"));
    assert!(h.contains("Bargeld"));
    for cents in [-15_000, -5_000, -10_000] {
        assert!(h.contains(&eur(cents)), "{cents}");
    }
    // The count is of bank bookings, not of parts.
    assert!(h.contains("1 Buchung<"));

    o.show_category = false;
    let notes_only = html(&report(vec![split.clone()]), &o);
    assert!(!notes_only.contains("Alltag › Lebensmittel"));
    assert!(notes_only.contains("Obst &lt;frisch&gt;"));
    assert!(notes_only.contains("Bargeld"));
    assert!(notes_only.contains("class=\"split-part\""));

    o.show_note = false;
    let minimal = html(&report(vec![split]), &o);
    assert!(!minimal.contains("Alltag › Lebensmittel"));
    assert!(!minimal.contains("Obst &lt;frisch&gt;"));
    assert!(!minimal.contains("Bargeld"));
    assert!(!minimal.contains("class=\"split-part\""));
}

/// A part without a path prints its category name.
#[test]
fn split_part_without_path_prints_its_name() {
    let mut p = part("", -100, "");
    p.category_name = "Bargeld".into();
    let split = PrintReportRow {
        parts: vec![p],
        ..row(1, 10, "Giro", "2025-03-05", -100, "X", "")
    };
    let h = html(&report(vec![split]), &PrintReportOptions::default());
    assert!(h.contains("<td class=\"category\">Bargeld</td>"));
}

/// #1662: a filtered split shows "<share> von <whole>", sums the share and leaves out
/// the parts; the direction follows the share.
#[test]
fn filtered_split_booking_shows_and_sums_the_share() {
    let filtered = PrintReportRow {
        category: "Lebensmittel".into(),
        expense_cents: -5_000,
        shown_cents: Some(-5_000),
        parts: vec![
            part("Lebensmittel", -5_000, ""),
            part("Bargeld", -10_000, "Kasse"),
        ],
        ..row(
            43,
            10,
            "Giro",
            "2025-03-06",
            -15_000,
            "Supermarkt",
            "Kartenzahlung",
        )
    };
    let t = totals(&[&filtered], "EUR");
    assert_eq!((t.expense_cents, t.net_cents), (-5_000, -5_000));
    let h = html(
        &report(vec![filtered.clone()]),
        &PrintReportOptions::default(),
    );
    assert!(h.contains(&eur(-5_000)));
    assert!(h.contains(&format!(
        "<div class=\"split-of\">von {}</div>",
        eur(-15_000)
    )));
    assert!(!h.contains("class=\"split-part\""));
    assert!(!h.contains("Kasse"));

    let positive_share = PrintReportRow {
        shown_cents: Some(2_000),
        ..row(
            44,
            10,
            "Giro",
            "2025-03-07",
            -5_000,
            "Shop",
            "Teilerstattung",
        )
    };
    let income_only = PrintReportOptions {
        direction: PrintReportDirection::Income,
        ..Default::default()
    };
    let both = [filtered, positive_share];
    let ids: Vec<i64> = printed_rows(&both, &income_only)
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, [44]);
}

/// #1662: statement style, other currencies with a share, and the column count of part
/// rows in a table with account column, category and daily balance.
#[test]
fn split_booking_statement_style_extra_currencies_and_columns() {
    let split = PrintReportRow {
        category: "Lebensmittel".into(),
        expense_cents: -5_000,
        parts: vec![
            part("Lebensmittel", -5_000, "Obst"),
            part("Bargeld", -10_000, ""),
        ],
        ..row(
            50,
            10,
            "Giro",
            "2025-03-05",
            -15_000,
            "Supermarkt",
            "Kartenzahlung",
        )
    };
    let filtered_usd = PrintReportRow {
        currency: "USD".into(),
        category: "Shopping".into(),
        expense_cents: -700,
        shown_cents: Some(-700),
        ..row(
            51,
            20,
            "Kreditkarte",
            "2025-03-05",
            -2_000,
            "Store",
            "Purchase",
        )
    };
    assert_eq!(
        extra_currencies(&[&split, &filtered_usd], "EUR"),
        [("USD".to_string(), -700)]
    );
    let o = PrintReportOptions {
        statement_style: true,
        show_daily_balance: true,
        ..Default::default()
    };
    let mut r = report(vec![split, filtered_usd]);
    r.daily_balances = HashMap::from([(0, HashMap::from([("2025-03-05".to_string(), 500_000)]))]);
    // Statement amounts are German whatever the user's format.
    let h = render_print_report(&r, &o, &PrintReportPaper::default(), &english_us());
    assert!(h.contains("\u{2212}50,00\u{a0}€"));
    assert!(h.contains("\u{2212}100,00\u{a0}€"));
    assert!(h.contains("von \u{2212}20,00\u{a0}$"));
    assert!(h.contains("tr.split-part td.split-detail"));
    assert!(h.contains("<body class=\"statement\">"));
    assert!(h.contains("BODYCLASS=\"paged statement\""));
    let start = h.find("<tr class=\"split-part\">").unwrap();
    let end = start + h[start..].find("</tr>").unwrap();
    assert_eq!(count(&h[start..end], "<td"), 6);
    // No totals in a statement.
    assert!(!h.contains("class=\"totals\""));
}

/// The statement of one account: owner, IBAN in groups, count, opening and closing
/// balance, created line without time in the footer.
#[test]
fn statement_of_one_account() {
    let o = PrintReportOptions {
        statement_style: true,
        ..Default::default()
    };
    let giro: Vec<PrintReportRow> = rows().into_iter().filter(|r| r.account_id == 10).collect();
    let mut r = report(giro);
    r.title = "Giro".into();
    r.accounts[0].owner = "Erika Mustermann".into();
    r.daily_balances =
        HashMap::from([(10, HashMap::from([("2025-03-02".to_string(), 1_000_000)]))]);
    let h = html(&r, &o);
    assert!(h.contains(
        "<h1>Giro</h1><p class=\"owner\">Erika Mustermann</p><p class=\"iban-line\">DE02 1203 0000 0000 2020 51</p><p class=\"meta\">März 2025 · 2 Umsätze</p>"
    ));
    // No end-of-day on the first day nor the day before: opening = 0; closing from history.
    assert!(h.contains(&format!(
        "<div class=\"period-balances\">\n  <div class=\"bal\">\n    <div class=\"bal-label\">Anfangssaldo</div>\n    <div class=\"bal-date\">01.03.2025</div>\n    <div class=\"bal-amount\">{}</div>\n  </div>\n  <div class=\"bal\">\n    <div class=\"bal-label\">Endsaldo</div>\n    <div class=\"bal-date\">02.03.2025</div>\n    <div class=\"bal-amount\">{}</div>\n  </div>\n</div>",
        eur(0),
        eur(1_000_000)
    )));
    assert!(h.contains("FOOTER=\"Erstellt am 11.11.2026\", FOOTERMID=\"Giro · März 2025\""));
    assert!(!h.contains("<h2>"));
}

#[test]
fn opening_balance_falls_back_to_the_day_before() {
    let giro: Vec<PrintReportRow> = rows().into_iter().filter(|r| r.account_id == 10).collect();
    let refs: Vec<&PrintReportRow> = giro.iter().collect();
    let before = HashMap::from([("2025-02-28".to_string(), 10_000)]);
    assert_eq!(
        html::opening_balance(&refs, &before),
        Some(("2025-03-01", 10_000))
    );
    // Closing = opening + all bookings when the last day has no end-of-day balance.
    assert_eq!(
        html::closing_balance(&refs, &before),
        Some(("2025-03-02", 10_000 + 250_000 - 4_599))
    );
    // The first day's end less its bookings.
    let first = HashMap::from([("2025-03-01".to_string(), 260_000)]);
    assert_eq!(
        html::opening_balance(&refs, &first),
        Some(("2025-03-01", 10_000))
    );
    assert_eq!(html::opening_balance(&[], &first), None);
}

#[test]
fn english_report() {
    let o = PrintReportOptions {
        show_daily_balance: true,
        ..Default::default()
    };
    let mut r = report(rows());
    r.daily_balances = HashMap::from([(0, HashMap::new())]);
    let h = with_language(Lang::En, || {
        render_print_report(&r, &o, &PrintReportPaper::default(), &english_us())
    });
    assert!(h.starts_with("<!doctype html><html lang=\"en\">"));
    for text in [
        "März 2025 · 3 transactions",
        "<th class=\"date\">Date</th><th>Account</th><th>Payee / Reference</th><th>Category</th><th class=\"amount\">Amount</th><th class=\"amount\">Daily Balance (All Accounts)</th>",
        "<td class=\"date\">03/02/2025</td>",
        "<td>Income</td><td class=\"amount\">€2,500.00</td>",
        "<td>Expenses</td><td class=\"amount\">\u{2212}€57.99</td>",
        "<tr class=\"net\"><td>Total</td>",
        "Balance on 03/31/2025",
        "PAGEOF=\"Page {p} of {n}\"",
    ] {
        assert!(h.contains(text), "{text}");
    }
    let one = PrintReportOptions {
        direction: PrintReportDirection::Income,
        ..Default::default()
    };
    let h = with_language(Lang::En, || {
        render_print_report(&r, &one, &PrintReportPaper::default(), &english_us())
    });
    assert!(h.contains("März 2025 · Income Only · 1 transaction<"));
}

/// Amounts as the platforms' currency formatter writes them (checked against
/// Foundation's `NumberFormatter` for de_DE, en_US, de_AT).
#[test]
fn amounts_follow_the_format() {
    let de = PrintReportFormat::german();
    let us = english_us();
    let at = PrintReportFormat {
        symbol_before: true,
        ..PrintReportFormat::german()
    };
    let cases: [(i64, &str, &str, &str, &str); 7] = [
        (
            -123_456,
            "EUR",
            "\u{2212}1.234,56\u{a0}€",
            "\u{2212}€1,234.56",
            "\u{2212}€\u{a0}1.234,56",
        ),
        (5, "EUR", "0,05\u{a0}€", "€0.05", "€\u{a0}0,05"),
        (
            -123_456,
            "USD",
            "\u{2212}1.234,56\u{a0}$",
            "\u{2212}$1,234.56",
            "\u{2212}$\u{a0}1.234,56",
        ),
        (5, "CHF", "0,05\u{a0}CHF", "CHF\u{a0}0.05", "CHF\u{a0}0,05"),
        (
            -123_456,
            "GBP",
            "\u{2212}1.234,56\u{a0}£",
            "\u{2212}£1,234.56",
            "\u{2212}£\u{a0}1.234,56",
        ),
        (
            -123_456,
            "JPY",
            "\u{2212}1.235\u{a0}¥",
            "\u{2212}¥1,235",
            "\u{2212}¥\u{a0}1.235",
        ),
        (
            123_456_789_00,
            "sek",
            "123.456.789,00\u{a0}SEK",
            "SEK\u{a0}123,456,789.00",
            "SEK\u{a0}123.456.789,00",
        ),
    ];
    for (cents, code, de_text, us_text, at_text) in cases {
        assert_eq!(money(cents, code, &de), de_text, "{cents} {code}");
        assert_eq!(money(cents, code, &us), us_text, "{cents} {code}");
        assert_eq!(money(cents, code, &at), at_text, "{cents} {code}");
    }
    assert_eq!(money(0, "", &de), "0,00\u{a0}€");
    // Half to even for currencies without minor units.
    assert_eq!(money(250, "JPY", &us), "¥2");
    assert_eq!(money(350, "JPY", &us), "¥4");
}

#[test]
fn days_follow_the_pattern() {
    let mut f = PrintReportFormat::german();
    assert_eq!(day("2026-11-09", &f), "09.11.2026");
    f.date_pattern = "MM/dd/yyyy".into();
    assert_eq!(day("2026-11-09", &f), "11/09/2026");
    f.date_pattern = "dd/MM/yyyy".into();
    assert_eq!(day("2026-11-09", &f), "09/11/2026");
    f.date_pattern = "dd-MM-yyyy".into();
    assert_eq!(day("2026-11-09", &f), "09-11-2026");
    // Not a day: printed as it is.
    assert_eq!(day("bald", &f), "bald");
    assert_eq!(day("", &f), "");
}

#[test]
fn small_helpers() {
    assert_eq!(
        iban_groups("DE02120300000000202051"),
        "DE02 1203 0000 0000 2020 51"
    );
    assert_eq!(iban_groups(""), "");
    assert_eq!(first_line("\n\n  Erste Zeile \r\nZweite"), "Erste Zeile");
    assert_eq!(first_line("a\u{2028}b"), "a");
    assert_eq!(first_line(""), "");
    assert_eq!(first_line("   \nReference"), "Reference");
    assert!(same_text("Straße", "STRASSE"));
    assert!(same_text("Übertrag", "ubertrag"));
    assert!(!same_text("a", "b"));
}

/// Swift's `esc` dropped what XML 1.0 forbids; the shared one does the same.
#[test]
fn escaping_drops_control_characters() {
    let mut r = report(rows());
    r.rows[0].counterparty = "A\u{1}B\u{FFFE}'&\"".into();
    let h = html(&r, &PrintReportOptions::default());
    assert!(h.contains("<div class=\"party\">AB&#39;&amp;&quot;</div>"));
}
