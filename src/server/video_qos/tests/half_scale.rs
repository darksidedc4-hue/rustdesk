use super::*;

const DISPLAY: &str = "half_scale";

fn session() -> VideoQoS {
    let mut qos = super::smoke::session(FPS, Quality::Balanced);
    qos.abr_config = true;
    qos.new_display(DISPLAY.to_owned());
    qos.set_support_changing_quality(DISPLAY, true);
    qos
}

fn second(qos: &mut VideoQoS, delay: u32) {
    qos.advance_ms(1000);
    let bitrate = (6000.0 * qos.ratio()) as u32;
    qos.store_bitrate(bitrate);
    qos.user_network_delay(1, delay);
    let encoded = qos.fps() as usize;
    qos.update_display_data(DISPLAY, encoded);
}

#[test]
fn congestion_asks_for_half_size_and_keeps_it() {
    let mut qos = session();
    qos.user_half_scale(1, true);
    for _ in 0..30 {
        second(&mut qos, 10);
    }
    assert!(!qos.half_scale(), "a healthy line keeps the full picture");
    for _ in 0..12 {
        second(&mut qos, 800);
    }
    assert!(qos.half_scale(), "confirmed congestion asks for the half size");
    for _ in 0..60 {
        second(&mut qos, 10);
    }
    assert!(qos.half_scale(), "no way back within a session");
    qos.on_connection_close(1);
    assert!(!qos.half_scale(), "the next session starts at the full size");
}

#[test]
fn mild_delay_keeps_full_size() {
    let mut qos = session();
    qos.user_half_scale(1, true);
    for _ in 0..30 {
        second(&mut qos, 10);
    }
    // one slow reply now and then is jitter, not a line that cannot carry the picture
    for delay in [400, 10, 10, 10, 10].repeat(12) {
        second(&mut qos, delay);
    }
    assert!(!qos.half_scale());
}

#[test]
fn viewer_that_cannot_stretch_keeps_full_size() {
    let mut qos = session();
    for _ in 0..30 {
        second(&mut qos, 10);
    }
    for _ in 0..12 {
        second(&mut qos, 800);
    }
    assert!(!qos.half_scale());
    qos.user_half_scale(1, true);
    assert!(qos.half_scale(), "the congestion itself was noted");
}
