//! Free functions exported to Swift. Each wrapper forwards to the `pub`
//! function of the same name, which carries the docs and which the Rust front
//! ends (Linux, Windows) call directly. `scripts/lint-ffi-exports.sh` keeps
//! `#[uniffi::export] fn` out of other modules.

use crate::asset_classification::{AssetClassification, ClassificationValues};
use crate::assets::AssetWeightPreset;
use crate::batch_csv::BatchCsvImport;
use crate::connectors::bank_directory::{BankSearchResult, Psd2Bank};
use crate::connectors::fints::bank_keys::Rah10KeyfileInfo;
use crate::connectors::fints_directory::FinTsBankInfo;
use crate::connectors::fints_presets::FinTsPreset;
use crate::export::{ExportCsvBalanceLine, ExportCsvColumns, ExportCsvRow, PrintReportAssets};
use crate::loans::{LoanSchedule, LoanScheduleInput};
use crate::mandates::MandateCsvImport;
use crate::models::{
    AccountKind, AccountKindSection, CategoryRole, CategoryRoleChoice, ConnectorKind, Holding,
};
use crate::payment_input::{GiroCodeMatrix, PaymentDetails};
use crate::planning::SplitDraft;
use crate::{BankDescriptor, CoreError};

#[uniffi::export(async_runtime = "tokio")]
async fn check_bitcoin_core(
    datadir: String,
    rpc_url: String,
    wallet: String,
) -> Result<String, CoreError> {
    crate::connectors::bitcoin_core::check_bitcoin_core(datadir, rpc_url, wallet).await
}

#[uniffi::export]
fn category_role_choices(
    role: Option<CategoryRole>,
    inherited_role: CategoryRole,
    has_parent: bool,
) -> Vec<CategoryRoleChoice> {
    crate::models::category_role_choices(role, inherited_role, has_parent)
}

#[uniffi::export]
fn loan_schedule_for(input: LoanScheduleInput) -> Result<LoanSchedule, CoreError> {
    crate::loans::loan_schedule_for(input)
}

#[uniffi::export]
fn core_version() -> String {
    crate::core_version()
}

#[uniffi::export]
fn fints_builtin_product_id_available() -> bool {
    crate::fints_builtin_product_id_available()
}

#[uniffi::export]
fn generate_master_key() -> Vec<u8> {
    crate::generate_master_key()
}

#[uniffi::export]
fn thread_write_count() -> u64 {
    crate::vault::thread_write_count()
}

#[uniffi::export]
fn set_language(code: String) {
    crate::i18n::set_language(code)
}

#[uniffi::export]
fn set_banking_block(all: bool, connector_ids: Vec<String>, message: String) {
    crate::banking_gate::set_banking_block(all, connector_ids, message)
}

#[uniffi::export]
fn clear_banking_block() {
    crate::banking_gate::clear_banking_block()
}

#[uniffi::export]
fn connector_kind_key(kind: ConnectorKind) -> String {
    crate::banking_gate::connector_kind_key(kind)
}

#[uniffi::export]
fn account_kind_section(kind: AccountKind) -> AccountKindSection {
    crate::connectors::account_kind_section(kind)
}

#[uniffi::export]
fn is_banking_blocked(key: String) -> bool {
    crate::banking_gate::is_banking_blocked(key)
}

#[uniffi::export]
fn bank_catalog() -> Vec<BankDescriptor> {
    crate::bank_catalog()
}

#[uniffi::export]
fn fints_presets() -> Vec<FinTsPreset> {
    crate::connectors::fints_presets::fints_presets()
}

#[uniffi::export]
fn psd2_catalog() -> Vec<Psd2Bank> {
    crate::connectors::bank_directory::psd2_catalog()
}

#[uniffi::export]
fn search_banks(
    query: String,
    live_psd2: Vec<Psd2Bank>,
    per_group_limit: u32,
) -> Vec<BankSearchResult> {
    crate::connectors::bank_directory::search_banks(query, live_psd2, per_group_limit)
}

#[uniffi::export]
fn match_psd2_bank_by_name(bank_name: String, candidates: Vec<Psd2Bank>) -> Option<Psd2Bank> {
    crate::connectors::bank_directory::match_psd2_bank_by_name(bank_name, candidates)
}

#[uniffi::export]
fn lookup_fints_bank_by_blz(blz: String) -> Option<FinTsBankInfo> {
    crate::connectors::fints_directory::lookup_fints_bank_by_blz(blz)
}

#[uniffi::export]
fn blz_from_bank_input(input: String) -> Option<String> {
    crate::connectors::fints_directory::blz_from_bank_input(input)
}

#[uniffi::export]
fn bic_for_iban(iban: String) -> Option<String> {
    crate::connectors::fints_directory::bic_for_iban(iban)
}

#[uniffi::export]
fn bank_name_for_iban(iban: String) -> Option<String> {
    crate::connectors::fints_directory::bank_name_for_iban(iban)
}

#[uniffi::export]
fn institution_domain(
    connector: Option<ConnectorKind>,
    kind: AccountKind,
    iban: String,
    bank_name: String,
) -> Option<String> {
    crate::institutions::institution_domain(connector, kind, iban, bank_name)
}

#[uniffi::export]
fn institution_domain_for_connection(connector: ConnectorKind) -> Option<String> {
    crate::institutions::institution_domain_for_connection(connector)
}

#[uniffi::export]
fn security_logo_domain(isin: String, wkn: String, name: String) -> Option<String> {
    crate::institutions::security_logo_domain(isin, wkn, name)
}

#[uniffi::export]
fn validate_iban(iban: String) -> bool {
    crate::connectors::validate_iban(iban)
}

#[uniffi::export]
fn parse_payment_text(text: String) -> PaymentDetails {
    crate::payment_input::parse_payment_text(text)
}

#[uniffi::export]
fn parse_epc_payload(payload: String) -> Option<PaymentDetails> {
    crate::payment_input::parse_epc_payload(payload)
}

#[uniffi::export]
fn parse_amount_loose(text: String) -> Option<i64> {
    crate::payment_input::parse_amount_loose(text)
}

#[uniffi::export]
fn girocode_payload(
    name: String,
    iban: String,
    bic: String,
    amount_cents: i64,
    purpose: String,
) -> Option<String> {
    crate::payment_input::girocode_payload(name, iban, bic, amount_cents, purpose)
}

#[uniffi::export]
fn girocode_matrix(payload: String) -> Option<GiroCodeMatrix> {
    crate::payment_input::girocode_matrix(payload)
}

#[uniffi::export]
fn normalize_phone_number(input: String) -> String {
    crate::connectors::trade_republic::normalize_phone_number(input)
}

#[uniffi::export]
fn inspect_rah10_keyfile(bytes: Vec<u8>, password: String) -> Result<Rah10KeyfileInfo, CoreError> {
    crate::connectors::fints::bank_keys::inspect_rah10_keyfile(bytes, password)
}

#[uniffi::export]
fn portal_schema_dump(json_bodies: Vec<String>, dom_rows_json: String) -> String {
    crate::importers::portal_import::portal_schema_dump(json_bodies, dom_rows_json)
}

/// Closing dates and PDF links of a captured statements list of a card portal
/// (schema-agnostic, see `parse_portal_statement_list`) together with its
/// shape: a recognized (also empty) list reads, other responses fail, and
/// `rejected` counts the captured entries whose PDF has no closing date.
#[uniffi::export]
fn parse_portal_statement_listing(
    body: String,
) -> crate::importers::portal_statements::PortalStatementListing {
    crate::importers::portal_statements::parse_portal_statement_listing(&body)
}

/// Closing dates and document references of a captured statements list whose
/// PDFs answer a second request per statement (Open Bank / Amazon Visa, see
/// [`parse_portal_statement_listing`]).
#[uniffi::export]
fn parse_portal_statement_refs(
    body: String,
) -> Vec<crate::importers::portal_statements::PortalStatementRef> {
    crate::importers::portal_statements::parse_portal_statement_refs(&body)
}

/// A part typed into the split sheet: an amount or a percentage of `total_cents` (#1663).
#[uniffi::export]
fn parse_split_part_to_cents(text: String, total_cents: i64) -> Result<i64, CoreError> {
    crate::money::parse_split_part(&text, total_cents)
}

/// `numerator / denominator` of `total_cents`, rounded toward zero (#1663); `None` when it
/// cannot be computed.
#[uniffi::export]
fn split_share_cents(total_cents: i64, numerator: i64, denominator: i64) -> Option<i64> {
    crate::money::share_cents(total_cents, numerator, denominator)
}

#[uniffi::export]
fn calculate_split_draft(booking_cents: i64, split_off_texts: Vec<String>) -> SplitDraft {
    crate::planning::calculate_split_draft(booking_cents, &split_off_texts)
}

#[uniffi::export]
fn split_amounts_match(booking_cents: i64, amounts: Vec<i64>) -> bool {
    crate::planning::split_amounts_match(booking_cents, amounts)
}

#[uniffi::export]
fn parse_amount_to_cents(text: String) -> Result<i64, CoreError> {
    crate::parse_amount_to_cents(text)
}

#[uniffi::export]
fn parse_batch_csv(text: String) -> BatchCsvImport {
    crate::batch_csv::parse_batch_csv(text)
}

#[uniffi::export]
fn parse_mandate_csv(text: String) -> MandateCsvImport {
    crate::mandates::parse_mandate_csv(text)
}

#[uniffi::export]
fn export_csv(
    rows: Vec<ExportCsvRow>,
    columns: ExportCsvColumns,
    balance_lines: Vec<ExportCsvBalanceLine>,
) -> String {
    crate::export::export_csv(rows, columns, balance_lines)
}

/// Stylesheet and paginator script of the booking print report (#3066).
#[uniffi::export]
fn print_report_assets() -> PrintReportAssets {
    crate::export::print_report_assets()
}

#[uniffi::export]
fn sanitize_report_text(text: String, known_terms: Vec<String>) -> String {
    crate::report_sanitizer::sanitize_report_text(text, known_terms)
}

#[uniffi::export]
fn account_color_palette() -> Vec<String> {
    crate::user_groups::account_color_palette()
}

#[uniffi::export]
fn asset_weight_presets() -> Vec<AssetWeightPreset> {
    crate::assets::asset_weight_presets()
}

#[uniffi::export]
fn classify_asset(
    holding: Holding,
    imported: ClassificationValues,
    user: ClassificationValues,
    confirmed_direct_crypto: bool,
) -> AssetClassification {
    crate::asset_classification::classify_asset(holding, imported, user, confirmed_direct_crypto)
}

#[uniffi::export]
fn holding_position_key(isin: String, name: String) -> Option<String> {
    crate::depot_values::observations::position_key(&isin, &name)
}

#[uniffi::export]
fn verify_hybrid_policy_signature(
    payload: Vec<u8>,
    ed25519_sig: Vec<u8>,
    ed25519_pubkeys_b64: Vec<String>,
    mldsa65_sig: Option<Vec<u8>>,
    mldsa65_pubkeys_b64: Vec<String>,
) -> bool {
    let ed_refs: Vec<&str> = ed25519_pubkeys_b64.iter().map(String::as_str).collect();
    let pq_refs: Vec<&str> = mldsa65_pubkeys_b64.iter().map(String::as_str).collect();
    crate::policy_signature::verify_hybrid_policy(
        &payload,
        &ed25519_sig,
        &ed_refs,
        mldsa65_sig.as_deref(),
        &pq_refs,
    )
}
