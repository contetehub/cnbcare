//! Wave 3B feature crate: Finance PB02 (`crm-feat-finance`).
//!
//! 1:1 Rust port of `pema/clinic/actions/{finance,finance_cash}.py` and
//! `pema/api/routers/finance.py`.

pub mod finance;
pub mod finance_cash;
pub mod router;

pub use finance::{
    approve_entry, close_period, create_entry, export_csv, list_entries, list_performers,
    list_periods, lock_month, overview, pay_period, resolve_scope, void_entry, HISTORY_MONTHS,
    PERFORMER_ROLES, PERIOD_PAID_MESSAGE, READ_PERMISSIONS, SERVICE_OFF_MESSAGE,
    UNKNOWN_SERVICE_MESSAGE,
};
pub use finance_cash::{
    create_for_order, list_billable_orders, list_invoices, list_notifications, list_payments,
    mark_notification_read, record_payment, ListInvoicesFilter, INVOICE_PERMISSIONS,
    NOTIFICATION_TITLE, ORDER_WITHOUT_VALUE_MESSAGE,
};
pub use router::{router, FinanceMonthScopeQuery, ListInvoicesQuery, ListPaymentsQuery};
