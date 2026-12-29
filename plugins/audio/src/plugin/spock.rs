use super::*;
use serde_json::json;

#[path = "../../../../spec/trace.rs"]
mod trace;

async fn stale_control(action: &str, step: &str, input: bool) {
    let mut state = AudioState {
        available: true,
        backend: AudioBackend::Native,
        ..Default::default()
    };
    let id = if input {
        "bluez_input.fixture"
    } else {
        "bluez_output.fixture"
    };
    let device = tests::make_device(id, 0.5, false);
    if input {
        state.input_devices.push(device);
    } else {
        state.output_devices.push(device);
    }
    let plugin = tests::make_plugin(state);
    let urn = Urn::new("audio", entity::audio::ENTITY_TYPE, id);
    let mut trace = trace::Trace::new(&format!("audio_device_{step}"));
    let mut observe = |event, accepted: bool| {
        let visible = plugin.get_entities().iter().any(|e| e.urn == urn);
        trace.record(
            event,
            json!([]),
            json!({"visible": visible, "accepted": accepted}),
        );
        visible
    };
    assert!(observe("init", false));
    {
        let mut state = lock_or_recover(&plugin.state);
        state.input_devices.clear();
        state.output_devices.clear();
    }
    assert!(!observe("unplug", false));
    let result = plugin
        .handle_action(urn.clone(), action.into(), json!({"value": 0.25}))
        .await;
    observe(step, result.is_ok());
    assert!(result.expect_err("missing target").to_string().contains(id));
}

#[tokio::test]
async fn unplugged_headphone_volume() {
    stale_control("set-volume", "volume", false).await;
}
#[tokio::test]
async fn unplugged_microphone_mute() {
    stale_control("toggle-mute", "mute", true).await;
}
#[tokio::test]
async fn unplugged_headphone_default() {
    stale_control("set-default", "make_default", false).await;
}

#[test]
fn sibling_card_does_not_duplicate_endpoints() {
    let mut state = AudioState {
        sinks: pactl::parse_sinks(
            "Sink #1\n\tName: alsa_output.usb-Headset-10.analog-stereo\n\tDescription: Headset\n",
            None,
        )
        .expect("sink"),
        sources: pactl::parse_sources(
            "Source #2\n\tName: alsa_input.usb-Headset-10.analog-stereo\n\tDescription: Headset\n",
            None,
        )
        .expect("source"),
        ..Default::default()
    };
    let card = CardInfo {
        name: "alsa_card.usb-Headset-10".into(),
        description: "Headset".into(),
        bus: Some("usb".into()),
        form_factor: None,
        icon_name: None,
        profiles: vec![],
        active_profile: "analog-stereo".into(),
    };
    let sibling = CardInfo {
        name: "alsa_card.usb-Headset-1".into(),
        ..card.clone()
    };
    state.cards.push(card);
    let mut trace = trace::Trace::new("audio_cards_sibling");
    let mut observe = |action, state: &AudioState| {
        let cards: Vec<_> = state
            .cards
            .iter()
            .map(|card| build_card_entity(card, state))
            .collect();
        let outputs = cards.iter().map(|c| c.sinks.len()).sum::<usize>();
        let inputs = cards.iter().map(|c| c.sources.len()).sum::<usize>();
        trace.record(
            action,
            json!([]),
            json!({"sibling":cards.len()>1,"outputs":outputs,"inputs":inputs}),
        );
        (outputs, inputs)
    };
    assert_eq!(observe("init", &state), (1, 1));
    state.cards.push(sibling);
    let plugged = observe("plug", &state);
    state.cards.pop();
    assert_eq!(observe("unplug", &state), (1, 1));
    assert_eq!(plugged, (1, 1));
}
