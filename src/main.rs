#![windows_subsystem = "windows"]

mod answer;
mod app;
mod drives;
mod exfat;
mod fat;
mod image;
mod job;
mod layout;
mod stick;
#[cfg(test)]
mod tools;
mod udf;
mod wim;

use std::path::PathBuf;

use eframe::egui;

const PRODUCT: wiz_ui::Product = wiz_ui::Product::BootWiz;
const NAME: &str = "BootWiz";

fn main() {
    let words: Vec<_> = std::env::args_os().skip(1).collect();
    // The copy of this program that Windows starts with more rights.
    #[cfg(windows)]
    if words.first().is_some_and(|word| word == "--open") {
        let words: Vec<String> = words[1..]
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        return drives::helper(&words);
    }
    match words.as_slice() {
        [] => window(None),
        [word] if word == "--version" => println!("bootwiz {}", env!("CARGO_PKG_VERSION")),
        [image] if !image.to_string_lossy().starts_with('-') => window(Some(image.into())),
        _ => {
            eprintln!("Usage: bootwiz [image | --version]");
            std::process::exit(2);
        }
    }
}

fn window(image: Option<PathBuf>) {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/bootwiz.png"))
        .unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: wiz_ui::frameless(egui::ViewportBuilder::default())
            .with_app_id("com.batchrouter.BootWiz")
            .with_title(NAME)
            .with_icon(icon)
            .with_resizable(true)
            .with_drag_and_drop(true)
            .with_inner_size([760.0, 680.0])
            .with_min_inner_size([460.0, 460.0]),
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    let result = eframe::run_native(
        NAME,
        options,
        Box::new(|creation| {
            wiz_ui::configure_product(&creation.egui_ctx, PRODUCT);
            let writer = app::Writer::start(creation.egui_ctx.clone(), image);
            writer.watch();
            Ok(Box::new(writer))
        }),
    );
    if let Err(error) = result {
        eprintln!("Could not start {NAME} ({error}).");
        std::process::exit(1);
    }
}
