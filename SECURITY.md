# Security Policy

## Scope and status

This repository is the research-prototype artifact for the CT-RSA 2027 paper
"Rewind and Replay: Simple, Practical Incremental PIR Enabling Time Travel".
It has **not** been independently audited and is not intended for production
deployments handling real user data.

Known, deliberate limitations of the prototype:

- No constant-time audit of the client decode path. Data-dependent
  shortcuts on secret values are avoided by design, but a fully
  constant-time-audited decode is explicitly out of scope for this
  prototype.
- Transcripts (the compact record of database mutations a client folds into
  a rewind or replay) are public by design — they carry no plaintext values,
  but their existence and size are observable.
- Time travel keeps deleted values readable to anyone who can still query
  inside the configured retention window: there is no cryptographic erasure,
  only pruning once a version falls outside retention.

## Reporting a vulnerability

Please **do not open a public issue** for security-relevant findings.
Instead, use one of:

- GitHub's private vulnerability reporting on this repository ("Security" →
  "Report a vulnerability"), or
- email the maintainer: <bao.ninh@orochi.network>.

## Supported versions

Pre-1.0: only the `main` branch receives fixes. Response and remediation are
best-effort; there is no SLA while the project is a paper artifact.
