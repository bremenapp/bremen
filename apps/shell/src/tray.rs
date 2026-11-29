//! The menu bar item: the B mark, with the count of tasks that need a response
//! beside it and its parts apart while work runs. Its menu lists those tasks
//! and the running ones; choosing one opens it in the window. The page sends
//! what to show from Home, so the core stays the only source of task state.
use crate::native::defaults;
use serde::Deserialize;
use std::sync::{Mutex, OnceLock};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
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
    badge: u64,
    working: bool,
}

static LAST: Mutex<Option<Shown>> = Mutex::new(None);

pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let menu = menu(app, &Tasks::default())?;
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
pub fn update(app: &AppHandle, tasks: Tasks, badge: u64, working: bool) {
    let Some(tray) = app.tray_by_id(ID) else {
        return;
    };
    let next = Shown {
        tasks,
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
    if previous.as_ref().map(|p| &p.tasks) != Some(&next.tasks) {
        drawn &= menu(app, &next.tasks)
            .and_then(|menu| tray.set_menu(Some(menu)))
            .is_ok();
    }
    *last = drawn.then_some(next);
}

fn menu(app: &AppHandle, tasks: &Tasks) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::new(app)?;
    let mut listed = false;
    for (heading, entries) in [
        ("Needs Response", &tasks.waiting),
        ("Running", &tasks.running),
    ] {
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
            menu.append(&MenuItem::with_id(
                app,
                id,
                label(&entry.title),
                true,
                None::<&str>,
            )?)?;
        }
    }
    if !listed {
        menu.append(&MenuItem::new(
            app,
            "No Running Tasks",
            false,
            None::<&str>,
        )?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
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
