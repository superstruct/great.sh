#!/usr/bin/env bash
set -euo pipefail

cat >spec.md <<'SPEC'
# Count the lines of a file

`count.sh FILE` prints the number of lines in FILE.
If FILE is missing or cannot be read, it prints `count.sh: cannot read: FILE`
to standard error and exits 1. With no argument it prints a usage line to
standard error and exits 2.
SPEC

cat >count.sh <<'SCRIPT'
#!/bin/sh
# Usage: count.sh FILE
theInputFile="$1"
if [ -z "$theInputFile" ]
then
    echo 'Usage: count.sh FILE' >&2 ; exit 2
fi
if ! [ -f "$theInputFile" ] || ! [ -r "$theInputFile" ]; then
  echo "count.sh: cannot read: $theInputFile" >&2
  exit 1
fi
awk 'END { print NR }' < "$theInputFile"
SCRIPT

{
  echo '--- /dev/null'
  echo '+++ b/count.sh'
  echo "@@ -0,0 +1,$(wc -l <count.sh | tr -d ' ') @@"
  sed 's/^/+/' count.sh
} >change.diff
