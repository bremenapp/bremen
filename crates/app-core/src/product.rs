use serde::Deserialize;
use std::sync::LazyLock;

/// Presentation metadata and stable installation identity, shared with the
/// native app and packaging script. A display-name change does not change IDs.
#[derive(Deserialize)]
pub struct Product {
    pub display_name: String,
}

impl Product {
    pub const JSON: &str = include_str!("../../../product.json");

    #[must_use]
    pub fn current() -> &'static Self {
        static PRODUCT: LazyLock<Product> = LazyLock::new(|| {
            serde_json::from_str(Product::JSON)
                .expect("The product metadata checked into the repository must be valid JSON")
        });
        &PRODUCT
    }
}
