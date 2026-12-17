The helper builds that Switchboard installs on remote hosts are built into
this folder by `scripts/hostd.sh`, which `scripts/app.sh` and
`scripts/release.sh` run before building the app. They are embedded in the app
binary. A build without them runs every host over plain ssh.
