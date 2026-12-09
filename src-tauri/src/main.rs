// リリースビルドでは黒いコンソール窓を出さない
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
mod app;
mod attach;
mod folders;

fn main() {
    app::run();
}
