fn main() {
    // The interface, built into the binary: `ui/`, served under the app's own scheme.
    wisp_webview::scheme::embed(std::path::Path::new("../ui"), "ui_files");
}
