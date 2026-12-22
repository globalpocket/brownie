# Disposable HERMES extension worker

This adapter is an internal subprocess protocol for a trusted host. It has no listener.
It is inert until the host starts it. The host deployment, user configuration, local
catalog, credentials, histories and approval UI are deliberately outside this patch.

Run with an isolated interpreter and -IB. A single JSON request on stdin produces
a single JSON result on stdout. Nonzero exit means failure. The host must supply
a clean environment and temporary home, enforce a deadline, terminate children
on cancellation and discard results from cancelled turns.

* For plugin and toolset discovery use the Hermes Agent 1.0.8 environment with
  runtime/hermes/src under the adapter root. Stage only an approved immutable
  plugin in an isolated profile. Sandbox all third-party code before launch.
  Hook-only plugins cannot provide callable functions.
* For MCP, install extensions.lock in a separate Python 3.14 environment. Use
  a host-built sandboxed stdio argv or a validated, approved Streamable HTTP URL.
  Never accept argv, paths, credentials or URLs from model output. The demo
  server is a stateless local calendar with no access to personal events.
* For Connectors the host pins the gateway and Portal origins and obtains
  approval for each service. Public discovery uses an anonymous GET.
  Authenticated use requires a separate account and is outside the offline tests.
* The host reads approved SKILL.md snapshots as untrusted instructions. Skills
  cannot modify permissions. The host exposes only enabled names and schemas,
  checks the current registration revision again after approval, and confirms
  external sends and mutations with destination and arguments before dispatch.

Run the offline tests from this directory with BROWNIE_MCP_PYTHON set to the
absolute SDK Python path and run python3 tests/test_extension_worker.py.
The stdio test is skipped when no SDK interpreter is configured.
