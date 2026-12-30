"""Deterministic loopback server for the native Rust integration test. No mic or network access."""
import asyncio
import sys
from aiohttp import web
from bridge import make_app
from test_bridge import FakeStream, FakeEndpointStream

async def main():
    runner = web.AppRunner(make_app(FakeEndpointStream if "--endpoint" in sys.argv else FakeStream, "secret-key"), access_log=None)
    await runner.setup()
    site = web.TCPSite(runner, "127.0.0.1", 0)
    await site.start()
    print(site._server.sockets[0].getsockname()[1], flush=True)
    try:
        await asyncio.Event().wait()
    finally:
        await runner.cleanup()

if __name__ == "__main__":
    asyncio.run(main())
