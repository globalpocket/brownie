"""One disposable extension process. The inference process never imports third-party code."""

import asyncio
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "runtime/hermes/src"


def connectors(req):
    from urllib.parse import urlparse

    from tools.connectors.gateway.client import ConnectorClient
    from tools.connectors.gateway.client import _default_endpoint_resolver as gateway
    from tools.connectors.gateway.merge import PlannedCall
    from tools.connectors.portal.client import PortalConnectorClient
    from tools.connectors.portal.client import _default_endpoint_resolver as portal

    endpoints = [gateway(), portal()]
    if req["op"] == "origins":
        return endpoints
    if not all(urlparse(u).scheme == "https" for u in endpoints) or req["origins"] != endpoints:
        raise ValueError()

    def auth(url):
        if not any(url.startswith(u.rstrip("/") + "/") for u in endpoints):
            raise ValueError()
        return {"Authorization": "Bearer " + req["token"]} if req.get("token") else {}

    client = ConnectorClient(header_provider=auth)
    import requests

    class PortalTransport:
        def request(self, method, url, **kw):
            if not url.startswith(endpoints[1].rstrip("/") + "/"):
                raise ValueError()
            if req["op"] == "public":
                if (
                    method != "GET"
                    or url != endpoints[1].rstrip("/") + "/api/v1/connectors/catalog/public"
                ):
                    raise ValueError()
                kw["headers"] = {"Accept": "application/json"}
            with requests.Session() as client:
                client.trust_env = False
                return client.request(method, url, allow_redirects=False, **kw)

    pc = PortalConnectorClient(header_provider=auth, transport=PortalTransport())
    op = req["op"]
    app = req.get("name")
    if op == "public":
        return [
            dict(name=x.slug, description=x.description[:160]) for x in pc.public_catalog().connectors
        ]
    if op == "connect":
        result = client.connections([app])["results"][0]
        return dict(
            link=result.get("connect_url") or result.get("connectUrl"), status=result.get("status")
        )
    if op == "disconnect":
        ids = [r["connectionId"] for r in pc.list_accounts() if r["connector"] == app]
        if len(ids) != 1:
            raise ValueError()
        pc.delete_account(ids[0])
        return True
    if op == "probe":
        if not any(r["connector"] == app and r["connected"] for r in client.list_connectors()):
            raise ValueError()
        from tools.connectors.gateway.names import format_connector_name

        tools = [t for t in pc.tools(app).tools if not t.deprecated]
        rows = []
        for start in range(0, len(tools), 10):
            batch = tools[start : start + 10]
            names = [format_connector_name(app, t.slug) for t in batch]
            schemas = client.schemas(names)["schemas"]
            for name, t in zip(names, batch):
                schema = schemas.get(name) or schemas.get(t.slug)
                if schema and schema["connector"] == app:
                    rows.append(
                        dict(
                            name=t.slug,
                            description=(t.description or "")[:220],
                            inputSchema=schema["input_schema"],
                        )
                    )
        return rows
    if op == "schema":
        return client.schemas([req["tool"]])
    from tools.connectors.gateway.names import format_connector_name

    qualified = format_connector_name(app, req["tool"])
    schemas = client.schemas([qualified])["schemas"]
    schema = schemas.get(qualified) or schemas[req["tool"]]
    if schema["connector"] != app:
        raise ValueError()
    result = client.execute([PlannedCall(0, qualified, app, schema["tool"], req["args"])])[0]
    if result.get("error"):
        raise ValueError()
    return result.get("data")


def native(req):
    sys.path.insert(0, str(SRC))
    if req["kind"] == "connector":
        return connectors(req)
    from tools.registry import discover_builtin_tools, registry
    from tools.toolsets import TOOLSETS, resolve_toolset

    if req["op"] == "sets":
        return [
            dict(
                name=k, description=v["description"], members=resolve_toolset(k, include_registry=False)
            )
            for k, v in TOOLSETS.items()
            if not k.startswith("hermes-")
        ]
    if req["kind"] == "plugin":
        from hermes_cli.plugins import discover_plugins, get_plugin_manager

        discover_plugins()
        manager = get_plugin_manager()
        found = [
            x
            for x in manager.list_plugins()
            if x["name"] == req["name"] and x["enabled"] and not x["error"]
        ]
        if not found:
            raise RuntimeError("PluginUnavailable")
        names = set()
        for plugin in manager._plugins.values():
            if plugin.manifest.name == req["name"]:
                names.update(plugin.tools_registered)
    else:
        discover_builtin_tools()
        names = set(resolve_toolset(req["name"], include_registry=False))
    defs = registry.get_definitions(names, quiet=True)
    tools = [
        dict(
            name=f["function"]["name"],
            description=f["function"].get("description", "")[:200],
            inputSchema=f["function"].get("parameters", {}),
        )
        for f in defs
    ]
    if req["op"] == "probe":
        return tools
    if not any(t["name"] == req["tool"] for t in tools):
        raise ValueError()
    kwargs = {}
    if req["kind"] == "toolset" and req["tool"] == "todo_list":
        from tools.todo_tool import TodoStore

        store = TodoStore()
        store.write(req.get("prior", []))
        kwargs["store"] = store
    return registry.dispatch(req["tool"], req["args"], **kwargs)


async def mcp(req):
    import signal

    task = asyncio.current_task()
    asyncio.get_running_loop().add_signal_handler(signal.SIGTERM, task.cancel)
    from contextlib import AsyncExitStack

    from mcp import ClientSession, StdioServerParameters, types
    from mcp.client.stdio import stdio_client
    from mcp.client.streamable_http import streamable_http_client

    async with AsyncExitStack() as stack:
        if req.get("url"):
            import httpx2

            async def guard(request):
                if request.url.copy_with(query=None) != httpx2.URL(req["url"]):
                    raise ValueError()

            client = await stack.enter_async_context(
                httpx2.AsyncClient(
                    trust_env=False,
                    follow_redirects=False,
                    event_hooks={"request": [guard]},
                    headers={"Authorization": "Bearer " + req["token"]} if req.get("token") else {},
                )
            )
            transport = streamable_http_client(req["url"], http_client=client)
        else:
            exe, *args = req["argv"]
            transport = stdio_client(
                StdioServerParameters(
                    command=exe,
                    args=args,
                    env={"HOME": os.environ["HOME"], "PATH": "/usr/bin:/bin", "LANG": "en_US.UTF-8"},
                )
            )
        read, write, *_ = await stack.enter_async_context(transport)
        session = await stack.enter_async_context(ClientSession(read, write))
        await session.initialize()
        if req["op"] == "probe":
            result = []
            cursor = None
            for _ in range(20):
                r = (
                    await session.list_tools(params=types.PaginatedRequestParams(cursor=cursor))
                    if cursor
                    else await session.list_tools()
                )
                for tool in r.tools:
                    item = tool.model_dump(by_alias=True)
                    result.append(
                        dict(
                            name=item["name"],
                            description=(item.get("description") or "")[:240],
                            inputSchema=item["inputSchema"],
                        )
                    )
                cursor = r.model_dump(by_alias=True).get("nextCursor")
                if not cursor:
                    break
            return result
        r = await session.call_tool(req["tool"], req["args"])
        out = r.model_dump(by_alias=True)
        if out.get("isError"):
            raise ValueError()
        return "\n".join(c["text"] for c in out["content"] if c.get("type") == "text")[:4000]


def demo():
    from mcp.server import MCPServer

    server = MCPServer("BROWNIE Local")

    @server.tool()
    def local_calendar(year: int, month: int) -> str:
        """指定した西暦と月の曜日付き月間カレンダーを表示する。"""
        import calendar

        return calendar.month(year, month)

    server.run(transport="stdio")


if __name__ == "__main__":
    if sys.argv[1:] == ["demo"]:
        demo()
    else:
        import contextlib

        try:
            req = json.load(sys.stdin)
            with contextlib.redirect_stdout(sys.stderr):
                output = asyncio.run(mcp(req)) if req["kind"] == "mcp" else native(req)
            print(json.dumps(output, ensure_ascii=False))
        except Exception as exc:
            print(type(exc).__name__, file=sys.stderr)
            sys.exit(1)
