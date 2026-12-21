//! Prints the rename table as JSON. `make export-mapping` writes it to
//! `devices/sigen-core/fields.json`.

fn main() {
    print!("{}", sigen_core::mapping::to_json());
}
