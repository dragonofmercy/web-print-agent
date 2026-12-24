// A debug build keeps its console, to show the logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Not a return from main: the threads that wait for a dialog must not hold the process.
    std::process::exit(printagent_core::bootstrap::main());
}
