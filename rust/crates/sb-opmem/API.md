# sb-opmem
open(dir) returns Store. Entry fields use snake_case; timestamps are chrono UTC.
Store exposes entries/get/put/delete/recalled/size/remove_all and run log
add_run/runs/update_run. Run serde fields retain Go JSON names and omission rules.
for_prompt and search return owned Entry lists; zero search limit is unlimited.
repo_key/remote_key normalize remotes; format_entry/parse_entry retain markdown
frontmatter. Mutations use a process-wide mutex and atomic changes counter.
