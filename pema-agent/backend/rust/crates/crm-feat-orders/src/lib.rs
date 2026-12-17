//! Wave 2B feature crate: product catalog and quick orders (`crm-feat-orders`).
//!
//! 1:1 Rust port of `pema/clinic/actions/{catalog,orders}.py` and `pema/api/routers/orders.py`.

pub mod catalog;
pub mod orders;
pub mod router;

pub use catalog::{
    catalog_summary, get_product, import_catalog, import_catalog_json, list_catalog_imports,
    list_catalog_products, load_products, product_out, CatalogImportRecord, ProductRow,
};
pub use orders::{
    approve, approved_for_patient, create_draft, get_order, list_orders, print_data, sheets,
    update_draft, ListOrdersFilter,
};
pub use router::{router, ListCatalogProductsQuery, ListOrdersQuery, PrintDataQuery};
