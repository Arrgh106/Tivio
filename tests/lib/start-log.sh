# start_log_problems: reads a container log on stdin and prints the lines
# that show a Postgres crash recovery or a warning; returns 0 when it found
# one, 1 when the log is clean.
#
# Only plain-text lines count. JSON lines are the structured logs of GoTrue,
# Storage and Caddy: their level is a field, and their messages name things
# like GoTrue's migrations add_recovery_codes_* (a bare "recovery" matched
# those). Postgres logs plain text with its severity ("LOG:  ", "WARNING:  ");
# the recovery pattern is its own wording for a start after a crash. The
# All-in-One services log their warnings as "tivio-aio: warning: ...".
#
# Postgres runs with log_min_messages=fatal, so a recovery normally logs
# nothing; the test's real guard is the cluster state "shut down" before the
# start (pg_controldata). This check only catches what does reach the log.
start_log_problems() {
    grep -v '^[[:space:]]*{' |
        grep -Ei '(LOG|WARNING|FATAL|PANIC): +(database system was (not properly shut down|interrupted|shut down in recovery)|.*automatic recovery in progress|redo (starts|done) at|invalid record length at|.*end-of-recovery)|warning:'
}
