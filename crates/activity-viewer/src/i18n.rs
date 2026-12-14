//! Internationalization for waft-activity-viewer.
//!
//! Same `OnceLock<I18n>` singleton pattern as waft-settings; widgets access
//! translations via `crate::i18n::t("key")`.

use std::sync::OnceLock;
use waft_i18n::I18n;

static I18N: OnceLock<I18n> = OnceLock::new();

fn i18n() -> &'static I18n {
    I18N.get_or_init(|| {
        I18n::new(&[
            ("en-US", include_str!("../locales/en-US/viewer.ftl")),
            ("cs-CZ", include_str!("../locales/cs-CZ/viewer.ftl")),
        ])
    })
}

pub fn t(id: &str) -> String {
    i18n().t(id)
}

pub fn t_args(id: &str, args: &[(&str, &str)]) -> String {
    i18n().t_args(id, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_args_substitutes_placeholders() {
        // Fluent wraps substituted values in isolation marks; assert the
        // argument value, not the exact glyphs.
        let more = t_args("viewer-load-more", &[("count", "64")]);
        assert!(more.contains("64"), "count substituted: {more}");
        let body = t_args("viewer-tag-delete-body", &[("name", "x")]);
        assert!(body.contains('x'), "name substituted: {body}");
    }
}
