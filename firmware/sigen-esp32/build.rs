//! Passes ESP-IDF's build settings to rustc.

fn main() {
    embuild::espidf::sysenv::output();
}
