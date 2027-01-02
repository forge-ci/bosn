# shellcheck shell=sh
# Answers every TCP connection on port 8080 with the row count read from the database.
set -eu
# PID 1 gets no default signal handling; without this every stop waits out its grace period.
trap 'exit 0' TERM
psql -h db -U postgres -qc 'CREATE TABLE IF NOT EXISTS visits (at timestamptz DEFAULT now())'
touch /tmp/ready
while :; do
    psql -h db -U postgres -qc 'INSERT INTO visits DEFAULT VALUES'
    psql -h db -U postgres -Atc 'SELECT count(*) FROM visits' >/tmp/count
    nc -l -p 8080 </tmp/count &
    wait $!
done
