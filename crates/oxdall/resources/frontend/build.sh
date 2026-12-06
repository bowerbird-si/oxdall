#!/bin/sh
# Regenerate the browser bundles. No JS or Sass tool is needed to build Oxdall.
set -eu
cd "$(dirname "$0")"
{
    printf '(() => {\n"use strict";\n'
    cat js/app.js js/itemImport.js js/quicklauncher.js js/liveStatRefresh.js
    printf '\n})();\n'
} > ../assets/app.js
bunx --package sass@1.98.0 sass --no-source-map --style=compressed --quiet sass/app.scss ../assets/app.css
