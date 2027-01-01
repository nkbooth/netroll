// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// The config CI uses for a pull request GitHub records as opened by
// dependabot[bot], and for nothing else. Dependabot writes a compare URL longer
// than the body limit into every version update, which no one can rewrap
// before the check runs, and can title a grouped update that holds one package
// past the header limit. Those two rules are lifted; no-story-refs and the
// conventional header still apply. main's own check lifts neither, so whoever
// merges a long title by hand gives it a short subject.
const base = require('./commitlint.config.cjs');

module.exports = { ...base, rules: { ...base.rules, 'body-max-line-length': [0], 'header-max-length': [0] } };
