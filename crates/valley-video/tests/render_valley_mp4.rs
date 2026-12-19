use std::fs;
use valley_video::{RenderConfig, render_valley_mp4};

#[test]
fn real_valley_simulation_renders_valid_mp4() {
    let out_path = std::env::temp_dir().join(format!(
        "valley_video_real_{}_{}.mp4",
        std::process::id(),
        line!()
    ));
    let _ = fs::remove_file(&out_path);

    let cfg = RenderConfig {
        seed: 20_260_813,
        days: 3,
        days_per_year: 90,
        founders: 8,
        scattered: true,
        world_km: 4,
        width: 320,
        height: 180,
        fps: 12,
        minutes_per_frame: 240,
    };

    let (frames, bytes) =
        render_valley_mp4(&cfg, &out_path).expect("real valley mp4 render should succeed");
    assert_eq!(frames, 18);
    assert!(bytes > 1000, "expected non-trivial mp4 size, got {bytes}");

    let data = fs::read(&out_path).expect("read generated mp4");
    assert!(data.len() >= 12);
    assert_eq!(
        &data[4..8],
        b"ftyp",
        "output should have ISO BMFF ftyp header"
    );

    let _ = fs::remove_file(&out_path);
}
