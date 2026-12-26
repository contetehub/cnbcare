//! Shared types and helpers of the native hub ("Kênh & Liên thông"): GHTK, MISA, the National Prescription Portal
//! and the chat channels.
//!
//! Wire shapes mirror `frontend/src/lib/pemahub/types.ts` name by name:
//! - `Hub*`: snake_case, instants as `DateTime<Utc>`, ids as `Uuid`, money in whole VND (`i64`).
//! - `PemaHub*`: camelCase, instants as ISO 8601 strings (`at` is Unix milliseconds), ids as `String`.
//! - `T | null` is always written (`null` when `None`); a field that is only optional (`?`) is left out when `None`.

#![forbid(unsafe_code)]

/// Declares a wire enum with its exact strings, `as_str` and `parse`.
macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $text:literal, )+
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            $( $(#[$vmeta])* #[serde(rename = $text)] $variant, )+
        }

        impl $name {
            /// The exact string used on the wire and in the database.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $text, )+
                }
            }

            /// The value written as `value`, or `None` when it is not one of the known strings.
            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    $( $text => Some(Self::$variant), )+
                    _ => None,
                }
            }
        }
    };
}

mod ghtk;
mod internal;
mod misa;
mod net;
mod pemahub;
mod rx;
mod secret;

pub use crate::ghtk::*;
pub use crate::internal::*;
pub use crate::misa::*;
pub use crate::net::is_public_ip;
pub use crate::pemahub::*;
pub use crate::rx::*;
pub use crate::secret::*;

use serde::{Deserialize, Serialize};

/// Every hub list. `total` counts all rows, also when the server caps `items`. Newest first.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubList<T> {
    pub items: Vec<T>,
    pub total: i64,
}
