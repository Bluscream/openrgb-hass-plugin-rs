//! Compiles the OpenRGB plugin shim. Needs Qt 6 matching your OpenRGB: set `QMAKE`.

fn main() -> Result<(), openrgb_plugin_build::Error> {
    // The id must be unique among OpenRGB plugins.
    openrgb_plugin_build::PluginBuild::new("org.example.openrgb-my-plugin", "My Plugin").build()
}
