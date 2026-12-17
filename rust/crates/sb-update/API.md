# sb-update
Updater::new(version, dir) supplies GitHub endpoints, timeout and release public
key. Public fields allow test endpoints, key and progress callback injection.
check_and_stage, latest_tag, ready_tag, install_staged and at_launch are synchronous.
Signatures authenticate SHA256SUMS before checksum verification and extraction.
Staged JSON retains Go's tag/payload names. parse_tag/newer_tag/asset_for and
install_root map directly to Go. swap_install restores the old install on failure.
