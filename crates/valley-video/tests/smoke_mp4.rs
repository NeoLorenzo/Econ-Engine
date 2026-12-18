use std::fs;
use valley_video::{VideoConfig, render_smoke_mp4};

#[test]
fn ffmpeg_pipeline_generates_valid_mp4() {
    let out_path = std::env::temp_dir().join(format!(
        "valley_video_smoke_{}_{}.mp4",
        std::process::id(),
        line!()
    ));
    let _ = fs::remove_file(&out_path);

    let cfg = VideoConfig {
        width: 320,
        height: 180,
        fps: 24,
        frames: 24,
    };
    let bytes = render_smoke_mp4(&cfg, 20_260_813, &out_path)
        .expect("smoke mp4 render via ffmpeg should succeed");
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
