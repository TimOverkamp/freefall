pub mod audio;
pub mod brain;
pub mod capture;
pub mod config;
pub mod control;
pub mod events;

pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("error while running Freefall");
}
