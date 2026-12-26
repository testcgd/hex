//! Both production renderers on one offscreen work area. No live microphone,
//! desktop capture, settings file or interactive overlay is involved.
use super::*;
use crate::dictation::indicator::{DictationIndicatorEvent as Event, IndicatorModel};
use crate::rune_hud::{
    BOTTOM_OFFSET, Painter, TOP_OFFSET, Target, dot_scope::Tuning, hud_placement::Layout,
    preview::Group,
};
use crate::rune_ui::offscreen;
use rune::text::TextSystem;

const HEIGHT: f32 = 170.0;
const DPI: f32 = 2.0;

#[test]
fn an_active_caption_can_move_hide_and_return_without_new_audio() {
    use crate::app_settings::AppSettings;
    use crate::rune_hud::live_text_place;
    let mut app = rune::App::new(rune::AppSpec::new("test", SIZE, || (), |_, _| rune::el()));
    let handle = app.overlay(
        OverlaySpec::new("test-caption", SIZE, view),
        Plate::default(),
    );
    let mut plate = Plate::default();
    let before = AppSettings {
        indicator_position: app_settings::indicator_position(),
        indicator_size: app_settings::indicator_size(),
        ..Default::default()
    };
    let mut settings = before.clone();
    settings.indicator_position = IndicatorPosition::Top;
    settings.indicator_size = IndicatorSize::Small;
    settings.apply_indicator();
    plate.set_words(String::new(), "第一句".into());
    plate.sync_words(&handle, live_text_place, false);
    assert!(plate.shown);
    assert_eq!(plate.size, IndicatorSize::Small);
    assert!(matches!(live_text_place(), Spot::Edge(ScreenEdge::Top, _)));
    settings.indicator_position = IndicatorPosition::Hidden;
    settings.apply_indicator();
    plate.sync_words(&handle, live_text_place, true);
    assert!(!plate.shown);
    plate.set_words(String::new(), "最新的修订".into());
    plate.sync_words(&handle, live_text_place, false);
    assert!(!plate.shown);
    settings.indicator_position = IndicatorPosition::Bottom;
    settings.indicator_size = IndicatorSize::ExtraLarge;
    settings.apply_indicator();
    plate.sync_words(&handle, live_text_place, true);
    assert!(plate.shown);
    assert_eq!(plate.size, IndicatorSize::ExtraLarge);
    assert_eq!(plate.tentative, "最新的修订");
    assert!(matches!(
        live_text_place(),
        Spot::Edge(ScreenEdge::Bottom, _)
    ));
    before.apply_indicator();
}

#[test]
fn dismissing_a_notice_never_reveals_words_from_a_finished_capture() {
    let mut plate = Plate::default();
    plate.set_words("previous".into(), " words".into());
    plate.show_failure("Cancel?".into());
    plate.words_ended();
    assert!(plate.take_failure());
    assert!(plate.should_hide());
    assert!(plate.stable.is_empty() && plate.tentative.is_empty());
}

fn fixture<const BOTTOM: bool>(plate: &Plate, cx: &mut Cx<Plate>) -> El {
    let position = if BOTTOM {
        IndicatorPosition::Bottom
    } else {
        IndicatorPosition::Top
    };
    let group = Group::new(position, plate.size.hud_scale(), false);
    let placement = group.words_spot(0.0).placement(plate.window_height());
    let OverlayPlacement::Edge { edge, margin, .. } = placement else {
        panic!("expected an edge");
    };
    let top = if edge == ScreenEdge::Bottom {
        HEIGHT - margin - plate.window_height()
    } else {
        margin
    };
    rune::col().w_full().pt(top).child(view(plate, cx))
}

#[test]
#[ignore = "set HEX_LIVE_TEXT_SNAPS to a folder; needs a GPU"]
fn grouped_snapshots() {
    let folder = std::path::PathBuf::from(std::env::var_os("HEX_LIVE_TEXT_SNAPS").unwrap());
    let gpu = rune::render::Gpu::try_new(rune::render::Gpu::instance(), None).unwrap();
    let painter = Painter::new(&gpu.device, offscreen::format());
    let (width, height) = ((SIZE.0 * DPI) as u32, (HEIGHT * DPI) as u32);
    let start = Instant::now();
    let mut model = IndicatorModel::new(Tuning::default(), start);
    model.handle(Event::Started, start, false);
    for frame in 1..=90 {
        let t = frame as f32 / 60.0;
        let now = start + Duration::from_secs_f32(t);
        let rms = 10_f32.powf(crate::rune_hud::dot_scope::demo_loudness(t) / 20.0);
        model.handle(
            Event::Meter {
                average: rms,
                peak: (3.0 * rms).min(1.0),
            },
            now,
            false,
        );
        model.step(now, 1.0 / 60.0, false);
    }
    let frame = model.frame();
    for (position, edge) in [
        (IndicatorPosition::Top, "top"),
        (IndicatorPosition::Bottom, "bottom"),
    ] {
        let bottom = position == IndicatorPosition::Bottom;
        for size in IndicatorSize::ALL {
            let group = Group::new(position, size.hud_scale(), false);
            let (w, h) = group.window();
            let x = (SIZE.0 - w) / 2.0;
            let y = if bottom {
                HEIGHT - BOTTOM_OFFSET - h
            } else {
                TOP_OFFSET
            };
            let hud = Target {
                viewport: [x * DPI, y * DPI, w * DPI, h * DPI],
                clip: [0, 0, width, height],
                scale: DPI,
            };
            let plate = Plate {
                tentative: "今天的会议改到下午三点。".into(),
                size,
                live: true,
                ..Default::default()
            };
            let mut rt = offscreen::runtime(
                plate,
                if bottom {
                    fixture::<true>
                } else {
                    fixture::<false>
                },
                (SIZE.0, HEIGHT),
                rune::Env {
                    system_dark: bottom,
                    scale: DPI,
                },
                TextSystem::new(rune_theme_opencode::FONTS, rune_theme_opencode::FAMILIES),
            );
            rt.settle_all();
            rt.frame(0.0);
            let [px, py, pw, ph] = rt
                .elements()
                .into_iter()
                .find(|el| el.key.as_deref() == Some("plate"))
                .unwrap()
                .rect;
            assert!((px + pw / 2.0 - SIZE.0 / 2.0).abs() < 1.0);
            let center = y + h / 2.0;
            let gap = if bottom {
                center - py - ph
            } else {
                py - center
            } - group.plate_height() / 2.0;
            assert!((gap - 6.0).abs() < 1.0, "visible gap {gap} at {size:?}");
            let mut renderer = offscreen::renderer(&gpu.device);
            let target = offscreen::target(&gpu.device, width, height);
            renderer.upload_images(&gpu.device, &gpu.queue, &mut rt.images);
            renderer.prepare(
                &gpu.device,
                &gpu.queue,
                &mut rt.text.atlas,
                &rt.instances,
                (width, height),
            );
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let backdrop = if bottom {
                [0.16, 0.18, 0.22, 1.]
            } else {
                [0.84, 0.86, 0.90, 1.]
            };
            renderer.draw(&mut encoder, &target.view, backdrop);
            let layout = Layout {
                fit: size.hud_scale(),
                ..Default::default()
            };
            let uniforms = painter.write(&frame, layout, hud, |buffer, bytes| {
                gpu.queue.write_buffer(buffer, 0, bytes)
            });
            painter.draw_over(&mut encoder, &target.view, hud, &uniforms);
            target.copy(&mut encoder);
            gpu.queue.submit([encoder.finish()]);
            let path = folder.join(format!("group-{edge}-{size:?}.png"));
            rune::render::write_png(&path, width, height, &target.read(&gpu.device)).unwrap();
        }
    }
}
