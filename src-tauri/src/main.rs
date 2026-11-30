// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let mut args = std::env::args().skip(1);
    // Agents start the app this way to search the user's other chats.
    if args.next().as_deref() == Some("mcp") {
        if let Some(dir) = args.next() {
            productor_lib::serve_history(dir.into(), args.next());
        }
        return;
    }
    productor_lib::run()
}
