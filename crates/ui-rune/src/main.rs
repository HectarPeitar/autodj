#![forbid(unsafe_code)]

mod app;
mod brain;
mod fixtures;
mod icons;
mod model;
mod theme;
mod view;
mod waveform;

fn main() {
    if let Err(err) = rune::set_app_icon(include_bytes!("../../../assets/icon.png")) {
        eprintln!("autodj-ui-rune: app icon: {err}");
    }
    app::build().run();
}
