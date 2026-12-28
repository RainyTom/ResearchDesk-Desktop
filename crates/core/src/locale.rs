//! Presentation language shared by the desktop and its background workers.
//! Paths, source text, model prompts and serialized identifiers are never translated.
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

static CHINESE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    English,
    SimplifiedChinese,
}

impl Language {
    pub fn current() -> Self {
        if CHINESE.load(Ordering::Relaxed) {
            Self::SimplifiedChinese
        } else {
            Self::English
        }
    }

    /// Called at startup and only after a successful appearance preference save.
    pub fn activate(self) {
        CHINESE.store(self == Self::SimplifiedChinese, Ordering::Relaxed);
    }
}

/// Select presentation text without allocating or looking up a runtime translation key.
#[macro_export]
macro_rules! tr {
    ($english:expr, $chinese:expr $(,)?) => {
        match $crate::Language::current() {
            $crate::Language::English => $english,
            $crate::Language::SimplifiedChinese => $chinese,
        }
    };
}

/// Check both format strings at compile time; evaluate arguments only in the selected arm.
#[macro_export]
macro_rules! trf {
    ($english:literal, $chinese:literal $(, $($args:tt)*)?) => {
        $crate::tr!(
            ::std::format!($english $(, $($args)*)?),
            ::std::format!($chinese $(, $($args)*)?),
        )
    };
}
