# Security policy

## Supported versions

RaRix is before 1.0. Security fixes go into the `main` branch and the latest version.

## Reporting a vulnerability

Please **do not open a public issue** for a security problem. Open the
[Security tab](https://github.com/samt-qa/RaRix/security) of this repository and choose **Report a
vulnerability**. Please include:

- what the problem is and what it allows,
- the steps or the archive that show it,
- your versions of RaRix and Windows.

## Of particular interest

Archives come from strangers, so these matter most:

- writing outside the chosen folder, or through a link,
- memory errors, hangs, or unbounded use of memory or disk while opening or extracting,
- a damaged or altered file reported as good,
- the encryption of created archives,
- the commands in File Explorer's menu (`shell/`) and the installer (`app/windows/`).
