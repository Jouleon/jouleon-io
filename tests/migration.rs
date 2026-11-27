use jouleon_io::Project;

#[test]
fn stored_v1_file_opens() {
    let s = include_str!("data/v1_buck.jouleon");
    Project::from_json(s).unwrap();
}
