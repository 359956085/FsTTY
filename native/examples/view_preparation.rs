//! Explicit, window-free SDK preparation diagnostic. Data is generated, not taken from sessions.
use slint::Model;
use slint_term::{
    core::{Terminal, TerminalSize},
    render::{Renderer, Theme},
    TerminalBinding,
};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = None;
    let mut family = "default".to_owned();
    let mut mode = "binding".to_owned();
    let mut lifetime = "overlap".to_owned();
    let mut args = std::env::args().skip(1);
    while let Some(key) = args.next() {
        let value = args.next().ok_or("missing option value")?;
        match key.as_str() {
            "--out" => out = Some(PathBuf::from(value)),
            "--font" => family = value,
            "--mode" => mode = value,
            "--lifetime" => lifetime = value,
            _ => return Err("expected --out, --font, --mode, --lifetime".into()),
        }
    }
    let out = out.ok_or("--out requires a fresh absolute directory outside the project")?;
    if !out.is_absolute() || out.exists() {
        return Err("use a fresh absolute output directory".into());
    }
    if !["default", "bundled"].contains(&family.as_str())
        || !["binding", "renderer"].contains(&mode.as_str())
        || !["overlap", "sequential"].contains(&lifetime.as_str())
    {
        return Err("unknown font or mode".into());
    }
    fs::create_dir_all(&out)?;
    let font = if family == "bundled" {
        slint_term::fonts::BUNDLED_FONT_FAMILY
    } else {
        ""
    };
    let mut timings = File::create(out.join("timing.tsv"))?;
    writeln!(timings,"iteration\tconstruct_us\tpolicy_us\tappearance_us\tinitial_fit_us\tfirst_refresh_us\tprepare_us")?;
    let mut images = File::create(out.join("images.tsv"))?;
    writeln!(images, "iteration\trow\twidth\theight\tbytes")?;
    let mut held_bindings = Vec::new();
    let mut held_renderers = Vec::new();
    for i in 0..8 {
        let mut t = Terminal::new(TerminalSize::new(100, 30));
        t.feed("\x1b[?25lNormal 中文 e\u{301}\r\n\x1b[1mBold 中文 e\u{301}\x1b[0m\r\n\x1b[3mItalic 中文 e\u{301}\x1b[0m\r\n\x1b[1;3mBold Italic 中文 e\u{301}\x1b[0m".as_bytes());
        let start = Instant::now();
        let (construct, policy, appearance, fit, refresh, prepare);
        let rows: Vec<slint::Image>;
        if mode == "binding" {
            let screen = Arc::new(Mutex::new(t));
            let mut view = TerminalBinding::attach(screen.clone(), |_| {});
            construct = start.elapsed().as_micros();
            let now = Instant::now();
            view.wheel_shortcuts.clear();
            view.shortcuts.clear();
            view.window_focus(false);
            policy = now.elapsed().as_micros();
            let now = Instant::now();
            view.set_font(font, 13.);
            view.set_theme(Theme::fstty("light", "default"));
            view.focus(false);
            appearance = now.elapsed().as_micros();
            let now = Instant::now();
            view.fit(1000., 700., 1.5);
            fit = now.elapsed().as_micros();
            prepare = start.elapsed().as_micros();
            let now = Instant::now();
            view.refresh();
            refresh = now.elapsed().as_micros();
            assert!(view.model().row_count() >= 4);
            rows = (0..4)
                .map(|row| view.model().row_data(row).unwrap())
                .collect();
            let (cw, ch) = view.cell_size();
            view.fit(8. + 100.25 * cw, 30.25 * ch, 1.5);
            view.refresh();
            assert_eq!(screen.lock().unwrap().size(), TerminalSize::new(100, 30));
            if lifetime == "overlap" {
                view.set_attached(false);
                held_bindings.push((view, screen));
            } else {
                drop(view);
                assert_eq!(Arc::strong_count(&screen), 1);
            }
        } else {
            let mut renderer = Renderer::new();
            construct = start.elapsed().as_micros();
            policy = 0;
            let now = Instant::now();
            renderer.configure(font, 13., 1.5);
            renderer.theme = Theme::fstty("light", "default");
            appearance = now.elapsed().as_micros();
            fit = 0;
            prepare = start.elapsed().as_micros();
            let now = Instant::now();
            rows = (0..4).map(|row| renderer.row(&t.row(row), None)).collect();
            refresh = now.elapsed().as_micros();
            if lifetime == "overlap" {
                renderer.clear_caches();
                held_renderers.push(renderer);
            }
        }
        writeln!(
            timings,
            "{i}\t{construct}\t{policy}\t{appearance}\t{fit}\t{refresh}\t{prepare}"
        )?;
        for (row, image) in rows.into_iter().enumerate() {
            let rgba = image
                .to_rgba8()
                .ok_or_else(|| io::Error::other("expected CPU row image"))?;
            writeln!(
                images,
                "{i}\t{row}\t{}\t{}\t{}",
                rgba.width(),
                rgba.height(),
                rgba.as_bytes().len()
            )?;
            fs::write(out.join(format!("image-{i}-{row}.rgba")), rgba.as_bytes())?;
        }
    }
    fs::write(out.join("scope.txt"),format!("mode={mode}\nfont={family}\nGenerated four-style Latin/CJK/combining rows, 8 instances, lifetime={lifetime}, CPU images. No GUI, I/O transport, window layout, clipboard input or frame-rate benchmark. First fit/refresh follows the binding presentation contract.\n"))?;
    for (binding, screen) in held_bindings {
        drop(binding);
        assert_eq!(Arc::strong_count(&screen), 1);
    }
    drop(held_renderers);
    Ok(())
}
