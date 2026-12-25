#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--mcp") {
        mesh_mate_lib::mcp_server::run_stdio();
        return;
    }
    if args.iter().any(|a| a == "--render-node") {
        mesh_mate_lib::lan_render::run_headless_node(&args);
        return;
    }
    mesh_mate_lib::run()
}
