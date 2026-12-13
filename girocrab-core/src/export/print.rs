//! Booking print and PDF report (GitHub #3066): the stylesheet and the paginator script
//! every platform puts into the report HTML. The paginator script lays the flowing
//! document out on fixed pages; its caller writes the opening `(function(){` and the
//! `var W=…, PAGEOF=…;` line (paper size, footer texts) in front of it.

const REPORT_CSS: &str = include_str!("print/report.css");
const PAGINATOR_JS: &str = include_str!("print/paginator.js");

/// Stylesheet and paginator body of the print report.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PrintReportAssets {
    /// Content of the `<style>` element.
    pub css: String,
    /// Paginator script after its variable line, ending with `})();`.
    pub paginator: String,
}

/// The files end with a newline; the report HTML has none after them.
pub fn print_report_assets() -> PrintReportAssets {
    PrintReportAssets {
        css: REPORT_CSS.trim_end().to_string(),
        paginator: PAGINATOR_JS.trim_end().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
