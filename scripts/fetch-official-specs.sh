#!/usr/bin/env bash
# Download official API specifications into reference/official/.
#
# These are the sources of truth that `cargo xtask check-specs` compares the
# hand-written wire types in fastllm-protocol against. reference/ is not under
# version control; re-run this script to refresh the snapshot. The resolved
# versions are recorded in reference/official/MANIFEST.txt.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dest="$root/reference/official"
mkdir -p "$dest/openai" "$dest/gemini"

curl_get() { curl --fail --silent --show-error --location --retry 3 "$@"; }

echo "openai: openapi.json"
curl_get -o "$dest/openai/openapi.json" \
  https://raw.githubusercontent.com/openai/openai-openapi/main/openapi.json
openai_commit="$(curl_get https://api.github.com/repos/openai/openai-openapi/commits/main \
  | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["sha"])')"

echo "gemini: discovery v1beta"
curl_get -o "$dest/gemini/discovery-v1beta.json" \
  'https://generativelanguage.googleapis.com/$discovery/rest?version=v1beta'

# Anthropic publishes no standalone OpenAPI file. The official Python SDK is
# generated from one and ships it (scripts/mock-spec.json.gz) for its mock
# test server; extract that copy.
echo "anthropic: anthropic-sdk-python (shallow clone) + bundled OpenAPI spec"
rm -rf "$dest/anthropic-sdk-python"
git clone --quiet --depth 1 https://github.com/anthropics/anthropic-sdk-python.git \
  "$dest/anthropic-sdk-python"
mkdir -p "$dest/anthropic"
gunzip -c "$dest/anthropic-sdk-python/scripts/mock-spec.json.gz" > "$dest/anthropic/openapi.json"

python3 -I - "$dest" "$openai_commit" <<'PY'
import json, subprocess, sys, datetime, pathlib
dest, openai_commit = pathlib.Path(sys.argv[1]), sys.argv[2]
import re
openai_version = json.loads((dest/"openai/openapi.json").read_text())["info"]["version"]
g = json.loads((dest/"gemini/discovery-v1beta.json").read_text())
sdk = dest/"anthropic-sdk-python"
sdk_commit = subprocess.check_output(["git","-C",str(sdk),"rev-parse","HEAD"], text=True).strip()
sdk_version = re.search(r'^version\s*=\s*"([^"]+)"', (sdk/"pyproject.toml").read_text(), re.M).group(1)
today = datetime.date.today().isoformat()
(dest/"MANIFEST.txt").write_text(f"""# Official API specification snapshot, fetched {today}
openai     openai/openai-openapi@{openai_commit}  info.version={openai_version}  openai/openapi.json
gemini     generativelanguage v1beta discovery  revision={g.get("revision")}  gemini/discovery-v1beta.json
anthropic  anthropics/anthropic-sdk-python@{sdk_commit}  version={sdk_version}  anthropic/openapi.json (from scripts/mock-spec.json.gz)
""")
PY
cat "$dest/MANIFEST.txt"
