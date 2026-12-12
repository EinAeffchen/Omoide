#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    #[default]
    Dark,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    pub fn load() -> Self {
        #[cfg(target_arch = "wasm32")]
        if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten())
            && storage.get_item("themeMode").ok().flatten().as_deref() == Some("light")
        {
            return Self::Light;
        }
        Self::Dark
    }

    pub fn apply(self) {
        #[cfg(target_arch = "wasm32")]
        if let Some(window) = web_sys::window() {
            if let Ok(Some(storage)) = window.local_storage() {
                let _ = storage.set_item("themeMode", self.as_str());
            }
            if let Some(document) = window.document() {
                let color = match self {
                    Self::Light => "#f5f0e7",
                    Self::Dark => "#211e1b",
                };
                if let Ok(Some(meta)) = document.query_selector("meta[name=\"theme-color\"]") {
                    let _ = meta.set_attribute("content", color);
                }
                if let Some(root) = document.document_element() {
                    let _ = root.set_attribute("data-theme", self.as_str());
                    let _ = root
                        .class_list()
                        .toggle_with_force("dark", self == Self::Dark);
                }
            }
        }
    }
}
