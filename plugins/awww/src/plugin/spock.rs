use super::*;
use serde_json::json;
#[path = "../../../../spec/trace.rs"]
mod trace;

#[test]
fn diagnostics_are_not_display_outputs() {
    let mut trace = trace::Trace::new("wallpaper_outputs_query");
    for (action, header, content) in [
        ("init", "", "image: /fixture/a: b.png"),
        (
            "diagnostic",
            "warning: deprecated option\n",
            "image: /fixture/a: b.png",
        ),
        ("fill", "", "color: 000000"),
    ] {
        let listing = format!(
            "{header}: DP-1: 1920x1080, scale: 1, currently displaying: {content}\neDP-1: 1280x720, scale: 1\n"
        );
        let outputs = parse_query_outputs(&listing);
        let image = outputs["DP-1"].as_deref() == Some("/fixture/a: b.png");
        trace.record(
            action,
            json!([]),
            json!({"image":image, "outputs":outputs.len()}),
        );
        assert_eq!(outputs.len(), 2);
        assert_eq!(image, action != "fill");
        assert_eq!(outputs["eDP-1"], None);
    }
}
