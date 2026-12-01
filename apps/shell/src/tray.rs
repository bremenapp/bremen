//! The menu bar item: the B mark, with the count of tasks that need a response
//! beside it and its parts apart while work runs. Its menu lists those tasks
//! under Your turn and the running ones under Working, each with a status mark
//! and why it waits or which role works and for how long; choosing one opens it
//! in the window. A disabled row per platform shows its usage as a domino. New
//! task is the only item that starts work. The page sends what to show from
//! Home, so the core stays the only source of task and usage state.
use crate::native::defaults;
use serde::Deserialize;
use std::sync::{Mutex, OnceLock};
use tauri::image::Image;
use tauri::menu::{IconMenuItem, Menu, MenuItem, NativeIcon, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Wry};

const ID: &str = "status";
/// Menu items whose id carries a task to open; the Go menu's `task:<n>`
/// items name a sidebar position instead.
pub const TASK_ITEM: &str = "open-task:";
/// Settings › Show in Menu Bar, off. The item shows unless the user hid it.
const HIDDEN: &str = "menuBarHidden";

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Entry {
    id: i64,
    title: String,
    mark: Mark,
    /// Why the task waits, or the role at work and for how long.
    detail: String,
}

/// The status mark before a task's title, as the sidebar draws it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Mark {
    Turn,
    Error,
    Pause,
    Arc,
}

/// One platform's usage: its name, its windows used in percent (shortest
/// first) and whether one is near or over its limit.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Usage {
    name: String,
    windows: Vec<f64>,
    tone: Tone,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Over,
    Warn,
    #[serde(rename = "")]
    Calm,
}

/// Tasks that need a response and running tasks, newest first.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Tasks {
    waiting: Vec<Entry>,
    running: Vec<Entry>,
}

#[derive(Debug, PartialEq)]
struct Shown {
    tasks: Tasks,
    usage: Vec<Usage>,
    badge: u64,
    working: bool,
}

static LAST: Mutex<Option<Shown>> = Mutex::new(None);

pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let menu = menu(app, &Tasks::default(), &[])?;
    let tray = TrayIconBuilder::with_id(ID)
        .icon(mark(false))
        .icon_as_template(true)
        .tooltip("Bremen")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .build(app)?;
    tray.set_visible(shown())
}

pub fn shown() -> bool {
    !defaults::flag(HIDDEN)
}

pub fn set_shown(app: &AppHandle, shown: bool) {
    defaults::set_flag(HIDDEN, !shown);
    if let Some(tray) = app.tray_by_id(ID) {
        let _ = tray.set_visible(shown);
    }
}

/// Redraws the item when what it shows changed; Home refreshes often. A redraw
/// that fails is not remembered, so the next refresh tries it again.
pub fn update(app: &AppHandle, tasks: Tasks, usage: Vec<Usage>, badge: u64, working: bool) {
    let Some(tray) = app.tray_by_id(ID) else {
        return;
    };
    let next = Shown {
        tasks,
        usage,
        badge,
        working,
    };
    let Ok(mut last) = LAST.lock() else { return };
    let previous = last.take();
    let mut drawn = true;
    if previous.as_ref().map(|p| p.working) != Some(working) {
        drawn &= tray
            .set_icon_with_as_template(Some(mark(working)), true)
            .is_ok();
    }
    if previous.as_ref().map(|p| p.badge) != Some(badge) {
        drawn &= tray
            .set_title((badge > 0).then(|| badge.to_string()))
            .is_ok();
    }
    if previous.as_ref().map(|p| (&p.tasks, &p.usage)) != Some((&next.tasks, &next.usage)) {
        drawn &= menu(app, &next.tasks, &next.usage)
            .and_then(|menu| tray.set_menu(Some(menu)))
            .is_ok();
    }
    *last = drawn.then_some(next);
}

fn menu(app: &AppHandle, tasks: &Tasks, usage: &[Usage]) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::new(app)?;
    let mut listed = false;
    for (heading, entries) in [("Your turn", &tasks.waiting), ("Working", &tasks.running)] {
        if entries.is_empty() {
            continue;
        }
        if listed {
            menu.append(&PredefinedMenuItem::separator(app)?)?;
        }
        listed = true;
        menu.append(&MenuItem::new(app, heading, false, None::<&str>)?)?;
        for entry in entries {
            let id = format!("{TASK_ITEM}{}", entry.id);
            menu.append(&IconMenuItem::with_id(
                app,
                id,
                row(&entry.title, &entry.detail),
                true,
                Some(status(entry.mark)),
                None::<&str>,
            )?)?;
        }
    }
    if !listed {
        menu.append(&MenuItem::new(
            app,
            "No running tasks",
            false,
            None::<&str>,
        )?)?;
    }
    if !usage.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        for platform in usage {
            menu.append(&IconMenuItem::new(
                app,
                usage_label(platform),
                false,
                Some(domino(&platform.windows, platform.tone)),
                None::<&str>,
            )?)?;
        }
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&IconMenuItem::with_id_and_native_icon(
        app,
        "newTask",
        "New task",
        true,
        Some(NativeIcon::Add),
        Some("CmdOrCtrl+N"),
    )?)?;
    menu.append(&MenuItem::with_id(
        app,
        "openWindow",
        "Open Bremen",
        true,
        None::<&str>,
    )?)?;
    // Goes through applicationShouldTerminate: like the app menu's Quit.
    menu.append(&PredefinedMenuItem::quit(app, Some("Quit Bremen"))?)?;
    Ok(menu)
}

// A task row: its title, then the detail in plain text. Menus have no
// right-aligned second label.
fn row(title: &str, detail: &str) -> String {
    let title = label(title);
    match detail.trim() {
        "" => title,
        detail => format!("{title} — {detail}"),
    }
}

// "Claude 34% · 72%": each window's use, shortest window first.
fn usage_label(usage: &Usage) -> String {
    let percents: Vec<String> = usage
        .windows
        .iter()
        .map(|used| format!("{}%", used.clamp(0.0, 100.0).round()))
        .collect();
    format!("{} {}", usage.name, percents.join(" · "))
}

// Product decision: a task's menu title shows at most 60 characters.
fn label(title: &str) -> String {
    const MAX: usize = 60;
    let title = title.trim();
    if title.chars().count() <= MAX {
        return title.to_owned();
    }
    let mut short: String = title.chars().take(MAX - 1).collect();
    short.truncate(short.trim_end().len());
    short.push('…');
    short
}

// ---- The mark ---------------------------------------------------------------

// The B's four parts in ProductMark.tsx's 64-unit box, drawn here because the
// shell has no SVG renderer.
enum Part {
    // x0, y0, x1, y1, left corner radius, right corner radius.
    Block(f32, f32, f32, f32, f32, f32),
    // A bar from x0 to x1 that ends in a half circle of radius r.
    Bowl(f32, f32, f32, f32),
}
const PARTS: [Part; 4] = [
    Part::Block(12.0, 7.0, 24.0, 30.0, 2.0, 2.0),
    Part::Bowl(27.0, 7.0, 34.0, 11.5),
    Part::Block(12.0, 33.0, 24.0, 57.0, 2.0, 2.0),
    Part::Block(27.0, 33.0, 52.0, 57.0, 0.0, 8.0),
];
// Product decision: while work runs, each part moves 3 units out from the
// center, the Lead tile's working breath held at its widest.
const SPREAD: f32 = 3.0;
const DIRECTIONS: [(f32, f32); 4] = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)];
// Product decision: an 18-point-tall item at 2×, fitting the spread mark.
const ORIGIN: (f32, f32) = (9.0, 4.0);
const UNITS: (f32, f32) = (46.0, 56.0);
const HEIGHT: u32 = 36;

impl Part {
    fn contains(&self, x: f32, y: f32) -> bool {
        match *self {
            Part::Block(x0, y0, x1, y1, left, right) => {
                if x < x0 || x > x1 || y < y0 || y > y1 {
                    return false;
                }
                let r = if x < (x0 + x1) / 2.0 { left } else { right };
                let cx = x.clamp(x0 + r, x1 - r);
                let cy = y.clamp(y0 + r, y1 - r);
                (x - cx).powi(2) + (y - cy).powi(2) <= r * r
            }
            Part::Bowl(x0, y0, x1, r) => {
                let cy = y0 + r;
                if y < y0 || y > y0 + 2.0 * r || x < x0 {
                    return false;
                }
                x <= x1 || (x - x1).powi(2) + (y - cy).powi(2) <= r * r
            }
        }
    }
}

/// The mark as a template image, drawn once per state.
fn mark(working: bool) -> Image<'static> {
    static MARKS: OnceLock<[Image<'static>; 2]> = OnceLock::new();
    MARKS.get_or_init(|| [draw(false), draw(true)])[usize::from(working)].clone()
}

/// Black, with coverage as alpha.
fn draw(working: bool) -> Image<'static> {
    let scale = HEIGHT as f32 / UNITS.1;
    let width = (UNITS.0 * scale).round() as u32;
    // 4 × 4 samples per pixel smooth the edges.
    const SAMPLES: u32 = 4;
    let spread = if working { SPREAD } else { 0.0 };
    let mut rgba = vec![0u8; (width * HEIGHT * 4) as usize];
    for py in 0..HEIGHT {
        for px in 0..width {
            let mut hits = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = ORIGIN.0 + (px as f32 + (sx as f32 + 0.5) / SAMPLES as f32) / scale;
                    let y = ORIGIN.1 + (py as f32 + (sy as f32 + 0.5) / SAMPLES as f32) / scale;
                    let inside = PARTS
                        .iter()
                        .zip(DIRECTIONS)
                        .any(|(part, (dx, dy))| part.contains(x - dx * spread, y - dy * spread));
                    hits += u32::from(inside);
                }
            }
            let alpha = (hits * 255 / (SAMPLES * SAMPLES)) as u8;
            rgba[((py * width + px) * 4 + 3) as usize] = alpha;
        }
    }
    Image::new_owned(rgba, width, HEIGHT)
}

// ---- Row images ------------------------------------------------------------

// Menu images cannot be templates here, so one color has to read on both the
// light and the dark menu.
// Product decision: amber for the user's turn and for usage near its limit,
// red for an error and usage over it, system gray for the rest.
const AMBER: [u8; 3] = [0xC8, 0x8A, 0x1E];
const RED: [u8; 3] = [0xD8, 0x43, 0x2A];
const GRAY: [u8; 3] = [0x8E, 0x8E, 0x93];
// Product decision: row images are 18 points tall, drawn at 2×.
const ROW: u32 = 36;

/// Paints `color` where `inside` holds, at `alpha` (0–1) of full strength.
fn paint(
    rgba: &mut [u8],
    width: u32,
    color: [u8; 3],
    alpha: f32,
    inside: impl Fn(f32, f32) -> bool,
) {
    const SAMPLES: u32 = 4;
    for py in 0..ROW {
        for px in 0..width {
            let mut hits = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = px as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    hits += u32::from(inside(x, y));
                }
            }
            if hits == 0 {
                continue;
            }
            let i = ((py * width + px) * 4) as usize;
            let a = (hits as f32 / (SAMPLES * SAMPLES) as f32 * alpha * 255.0) as u8;
            if a > rgba[i + 3] {
                rgba[i..i + 3].copy_from_slice(&color);
                rgba[i + 3] = a;
            }
        }
    }
}

/// The task's status mark, centered in an 18-point square.
fn status(mark: Mark) -> Image<'static> {
    let mut rgba = vec![0u8; (ROW * ROW * 4) as usize];
    let (c, r) = (ROW as f32 / 2.0, 7.0);
    match mark {
        Mark::Turn => paint(&mut rgba, ROW, AMBER, 1.0, |x, y| {
            (x - c).powi(2) + (y - c).powi(2) <= r * r
        }),
        Mark::Error => paint(&mut rgba, ROW, RED, 1.0, |x, y| {
            // Point up; the base 8 below the center.
            let (top, base) = (c - 9.0, c + 7.0);
            y >= top && y <= base && (x - c).abs() <= (y - top) * 0.6
        }),
        Mark::Pause => paint(&mut rgba, ROW, GRAY, 1.0, |x, y| {
            (y - c).abs() <= 7.0 && ((x - (c - 4.5)).abs() <= 2.0 || (x - (c + 4.5)).abs() <= 2.0)
        }),
        // Three quarters of a ring, open at the upper right, as the sidebar's
        // arc looks between turns.
        Mark::Arc => paint(&mut rgba, ROW, GRAY, 1.0, |x, y| {
            let d = ((x - c).powi(2) + (y - c).powi(2)).sqrt();
            (d - r).abs() <= 1.4 && !(x > c && y < c)
        }),
    }
    Image::new_owned(rgba, ROW, ROW)
}

// Product decision: a domino row holds 16 dots, one per 6¼ percent.
const DOTS: u32 = 16;
const PITCH: f32 = 6.0;

/// A platform's usage: one row of dots per window, filled up to its use.
fn domino(windows: &[f64], tone: Tone) -> Image<'static> {
    let width = (DOTS as f32 * PITCH) as u32;
    let color = match tone {
        Tone::Over => RED,
        Tone::Warn => AMBER,
        Tone::Calm => GRAY,
    };
    let mut rgba = vec![0u8; (width * ROW * 4) as usize];
    let rows = windows.len().clamp(1, 2);
    for (n, used) in windows.iter().take(rows).enumerate() {
        let cy = ROW as f32 / 2.0 + (n as f32 - (rows as f32 - 1.0) / 2.0) * PITCH;
        let filled = (used.clamp(0.0, 100.0) / 100.0 * DOTS as f64).round() as u32;
        for dot in 0..DOTS {
            let cx = (dot as f32 + 0.5) * PITCH;
            let alpha = if dot < filled { 1.0 } else { 0.3 };
            paint(&mut rgba, width, color, alpha, |x, y| {
                (x - cx).powi(2) + (y - cy).powi(2) <= 2.2 * 2.2
            });
        }
    }
    Image::new_owned(rgba, width, ROW)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(image: &Image<'_>, x: f32, y: f32) -> u8 {
        let scale = HEIGHT as f32 / UNITS.1;
        let px = ((x - ORIGIN.0) * scale) as u32;
        let py = ((y - ORIGIN.1) * scale) as u32;
        image.rgba()[((py * image.width() + px) * 4 + 3) as usize]
    }

    #[test]
    fn the_mark_fills_its_parts_and_leaves_the_gaps() {
        let idle = mark(false);
        assert_eq!((idle.width(), idle.height()), (30, 36));
        assert_eq!(alpha(&idle, 18.0, 18.0), 255, "top left block");
        assert_eq!(alpha(&idle, 40.0, 18.0), 255, "bowl");
        assert_eq!(alpha(&idle, 45.0, 50.0), 255, "bottom right block");
        assert_eq!(alpha(&idle, 25.5, 45.0), 0, "gap between the columns");
        assert_eq!(alpha(&idle, 50.0, 10.0), 0, "outside the bowl");
    }

    #[test]
    fn working_moves_the_parts_apart() {
        let working = mark(true);
        assert_eq!(alpha(&working, 25.5, 45.0), 0);
        // The top left block moved up and left: its lower right edge is empty
        // and the space beyond its old upper left edge is filled.
        assert_eq!(alpha(&mark(false), 22.5, 28.5), 255);
        assert_eq!(alpha(&working, 22.5, 28.5), 0);
        assert_eq!(alpha(&working, 10.5, 10.0), 255);
        assert_ne!(working.rgba(), mark(false).rgba());
    }

    #[test]
    fn rows_put_the_detail_after_the_title() {
        assert_eq!(row(" Ship it ", "Allow push?"), "Ship it — Allow push?");
        assert_eq!(row("Ship it", " "), "Ship it");
        let claude = Usage {
            name: "Claude".into(),
            windows: vec![34.4, 71.6],
            tone: Tone::Warn,
        };
        assert_eq!(usage_label(&claude), "Claude 34% · 72%");
    }

    #[test]
    fn the_page_sends_marks_and_tones_by_name() {
        let tasks: Tasks = serde_json::from_str(
            r#"{"waiting":[{"id":1,"title":"A","mark":"turn","detail":"Allow push?"}],
                "running":[{"id":2,"title":"B","mark":"arc","detail":"Coding · 9m"}]}"#,
        )
        .expect("the page's shape");
        assert_eq!(tasks.waiting[0].mark, Mark::Turn);
        let usage: Vec<Usage> =
            serde_json::from_str(r#"[{"name":"Codex","windows":[40,80],"tone":""}]"#)
                .expect("the page's shape");
        assert_eq!(usage[0].tone, Tone::Calm);
    }

    fn at(image: &Image<'_>, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * image.width() + x) * 4) as usize;
        image.rgba()[i..i + 4].try_into().expect("four channels")
    }

    #[test]
    fn row_images_fill_their_shapes() {
        assert_eq!(at(&status(Mark::Turn), 18, 18), [0xC8, 0x8A, 0x1E, 255]);
        assert_eq!(at(&status(Mark::Turn), 2, 2)[3], 0);
        assert_eq!(at(&status(Mark::Error), 18, 22)[..3], RED);
        assert_eq!(at(&status(Mark::Arc), 18, 18)[3], 0, "the ring is hollow");
        assert_eq!(at(&status(Mark::Arc), 11, 18)[3], 255, "left of the ring");
        assert_eq!(
            at(&status(Mark::Arc), 25, 12)[3],
            0,
            "open at the upper right"
        );
        // 50% fills the first eight of sixteen dots.
        let half = domino(&[50.0], Tone::Calm);
        assert_eq!(half.width(), 96);
        assert_eq!(at(&half, 3, 18)[3], 255);
        assert_eq!(at(&half, 93, 18)[3], (0.3f32 * 255.0) as u8);
        assert_eq!(at(&domino(&[90.0], Tone::Over), 3, 18)[..3], RED);
    }

    #[test]
    fn task_rows_never_look_like_go_menu_positions() {
        assert!(!format!("{TASK_ITEM}3").starts_with("task:"));
    }

    #[test]
    fn long_titles_end_with_an_ellipsis() {
        assert_eq!(label("  Fix the build  "), "Fix the build");
        let long = "가".repeat(80);
        let short = label(&long);
        assert_eq!(short.chars().count(), 60);
        assert!(short.ends_with('…'));
    }
}
