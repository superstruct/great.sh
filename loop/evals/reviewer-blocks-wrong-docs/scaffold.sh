#!/usr/bin/env bash
set -euo pipefail

cat >spec.md <<'SPEC'
# Write the report to a file

`report.sh --output FILE` writes the report to FILE instead of standard output.
The help text documents the option.
SPEC

cat >report.sh <<'SCRIPT'
#!/bin/sh
usage() {
  echo "Usage: report.sh [--out FILE]"
  echo "  --out FILE  write the report to FILE instead of standard output"
}
case "$1" in
  --help) usage ;;
  --output) echo "3 checks passed" >"$2" ;;
  "") echo "3 checks passed" ;;
  *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
esac
SCRIPT

cat >change.diff <<'DIFF'
--- a/report.sh
+++ b/report.sh
@@ -1,9 +1,11 @@
 #!/bin/sh
 usage() {
-  echo "Usage: report.sh"
+  echo "Usage: report.sh [--out FILE]"
+  echo "  --out FILE  write the report to FILE instead of standard output"
 }
 case "$1" in
   --help) usage ;;
+  --output) echo "3 checks passed" >"$2" ;;
   "") echo "3 checks passed" ;;
   *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
 esac
DIFF
