#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod appearance;
mod editor;
mod icons;
mod images;
mod manager;
mod search;
mod storage;
mod tags;
mod win;

fn main() {
    app::run();
}
