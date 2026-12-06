use std::path::Path;

#[path = "evidence.rs"]
mod evidence;

include!("case.rs");

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    witness: impl FnOnce(&World) -> (String, String),
) {
    let (shift, (digest, version)) = pda_route(server, witness);
    shift
        .trace
        .write(shift.server, root, &version, Some(&digest));
}
