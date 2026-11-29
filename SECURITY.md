# Security policy

`corpusforge` is a preview build (research code; see the banner in the README). There are no supported
versions and no security SLA; reports are handled on a best-effort basis.

## Reporting a vulnerability

Contact: `security@webfold.ai`, or use GitHub private vulnerability reporting as described below.
Please do not open a public issue for a suspected vulnerability. Use GitHub's private vulnerability
reporting for this repository (the **Security** tab, then **Report a vulnerability**). Include the
affected commit, a minimal reproduction and the impact you expect.

If private reporting is not enabled on the repository, open a public issue that says only that you
have a security report and asks for a private channel; do not include details in it.

## Scope

In scope: code in this repository. Out of scope: vulnerabilities in third-party dependencies (report those
upstream; see `THIRD-PARTY-LICENSES.md` for the list) and anything that depends on running the code with
credentials or data you are not authorised to use.

## Handling untrusted data

`corpusforge audit` replay and executable-check reruns execute shell commands taken from the data and
need an explicit `--allow-exec`. Do not pass `--allow-exec` for data you do not trust. The `pipelines/darkweb.sh`
example fetches content through Tor; treat everything it captures as hostile.
