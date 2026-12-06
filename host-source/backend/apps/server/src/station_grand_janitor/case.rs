include!("scenario.rs");

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    witness: impl FnOnce(&World) -> (String, String, usize),
) {
    run_j59(
        server,
        root,
        super::spill::spawn_opt_in_liquid_spill,
        |world, janitor| {
            let receipt = super::transfer::last_janitor_disposal(world, janitor)?;
            Some((receipt.drain, receipt.sequence, receipt.mixture.clone()))
        },
        witness,
    );
}
