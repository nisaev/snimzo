//! Keep the two translations together so a new action has a label in both
//! languages. The active language also applies to errors from worker threads.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum Language {
    #[default]
    System = 0,
    Russian = 1,
    English = 2,
}

impl Language {
    #[cfg(any(windows, test))]
    fn resolve(self, windows_ui: u16) -> Self {
        match self {
            Self::System if windows_ui & 0x03ff == 0x19 => Self::Russian,
            Self::System => Self::English,
            explicit => explicit,
        }
    }

    pub fn resolved(self) -> Self {
        #[cfg(all(windows, not(test)))]
        {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetUserDefaultUILanguage() -> u16;
            }
            self.resolve(unsafe { GetUserDefaultUILanguage() })
        }
        #[cfg(all(unix, not(test)))]
        {
            if self != Self::System {
                return self;
            }
            let locale = crate::desktop::system_language().unwrap_or_default();
            if locale
                .split(['_', '-', '.', ':'])
                .next()
                .is_some_and(|l| l.eq_ignore_ascii_case("ru"))
            {
                Self::Russian
            } else {
                Self::English
            }
        }
        #[cfg(test)]
        self.resolve(0x0419)
    }
}

#[cfg(not(test))]
static ENGLISH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

#[cfg(test)]
thread_local! {
    static ENGLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn set(language: Language) {
    let use_english = language.resolved() == Language::English;
    #[cfg(not(test))]
    ENGLISH.store(use_english, std::sync::atomic::Ordering::Release);
    #[cfg(test)]
    ENGLISH.set(use_english);
}

pub fn english() -> bool {
    #[cfg(not(test))]
    return ENGLISH.load(std::sync::atomic::Ordering::Acquire);
    #[cfg(test)]
    ENGLISH.get()
}

macro_rules! tr {
    ($ru:expr, $en:expr $(,)?) => {
        if $crate::i18n::english() {
            $en
        } else {
            $ru
        }
    };
}

macro_rules! trf {
    ($ru:literal, $en:literal $(, $($arg:tt)*)?) => {
        if $crate::i18n::english() {
            format!($en $(, $($arg)*)?)
        } else {
            format!($ru $(, $($arg)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn russian_and_english_ui_use_windows_language_with_fallback_and_override() {
        for id in [0x0419, 0x0819, 0x0c19] {
            assert_eq!(Language::System.resolve(id), Language::Russian);
            assert_eq!(Language::English.resolve(id), Language::English);
        }
        for id in [0, 0x0409, 0x0809, 0x040c, 0x0407, 0x0422] {
            assert_eq!(Language::System.resolve(id), Language::English);
            assert_eq!(Language::Russian.resolve(id), Language::Russian);
        }
        let count = 4;
        for (lang, name) in [
            (Language::English, "Edit 4"),
            (Language::Russian, "Правка 4"),
        ] {
            set(lang);
            assert_eq!(trf!("Правка {count}", "Edit {count}"), name);
            assert_eq!(tr!("Правка 4", "Edit 4"), name);
        }
    }
}
