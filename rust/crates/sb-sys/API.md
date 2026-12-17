# sb-sys
Synchronous API; Go names map to snake_case. `command(name, args)` returns
`std::process::Command`; configure env/directory/stdio before `start_process`.
On Unix `start_process(&mut Command, low)` creates a process group and returns Child;
`kill_tree(pid)` and `end_trees(&[pid], grace)` terminate descendants and groups.
`start_terminal(argv, dir, env)` returns Terminal (Read + Write), public file/child,
wait and kill. Environment is a slice of `KEY=value` strings.
`read_procs`, `parse_procs`, `tree_usage`, `read_load`, `parse_proc_load`,
`parse_sysctl_load` correspond to Go functions. Proc/Usage/Load fields are public
snake_case; Load implements Display, overloaded, calm. LoadWatch::step takes &Load.
`read_cgroup_load(prev, host)` returns Option<(Load, CgroupSample)>;
`read_cgroup_load_at(root, prev, host)` allows isolated roots without global mutation.
CgroupSample uses Duration usage and Option<Instant> at.
