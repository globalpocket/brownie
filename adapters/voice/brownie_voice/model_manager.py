"""Local inventory and revision-pinned Hugging Face downloads."""

import asyncio
import hashlib
import json
import os
import re
import shutil
import time
import urllib.parse as url

if __package__:
    from . import preferences as p
else:
    import preferences as p
from pathlib import Path

ROOT = p.ROOT
DEST = p.HOME / "models"
DEFAULTS = {
    "google_gemma-4-26B-A4B-it-Q4_K_M.gguf": "gemma",
    "ggml-large-v3-turbo-q5_0.bin": "turbo",
    "mmproj-gemma-4-26B-A4B-it-Q8_0.gguf": "builtin",
    "mtp-google_gemma-4-26B-A4B-it-Q8_0.gguf": "builtin",
}


def digest(s):
    return hashlib.sha256(s.encode()).hexdigest()[:24]


def kind(name):
    n = name.lower()
    if re.fullmatch(r"ggml-[\w.-]+\.bin", n):
        return "whisper"
    if n.endswith((".gguf", ".gguf_file")):
        return "projector" if "mmproj" in n else "draft" if "mtp" in n else "model"


def split(name):
    m = re.search(r"-(\d{5})-of-(\d{5})\.gguf$", name, re.I)
    if not m:
        return [name]
    if int(m[1]) != 1 or not 1 <= int(m[2]) <= 100:
        return []
    return [name[: m.start(1)] + f"{i:05}" + name[m.end(1) :] for i in range(1, int(m[2]) + 1)]


def inventory():
    rows = []
    for folder in (ROOT / "models", ROOT / "runtime/brownie-voice/models", *DEST.glob("*")):
        if folder.resolve() != folder or not folder.is_dir():
            continue
        for path in folder.iterdir():
            n = path.name
            if (
                not kind(n)
                or not re.fullmatch(r"[\w.+-]+", n)
                or n.startswith(".")
                or n.startswith("localvqe")
            ):
                continue
            parts = split(n)
            if not parts:
                continue
            size = 0
            valid = True
            for part in parts:
                f = folder / part
                if f.is_symlink() or not f.is_file():
                    valid = False
                    continue
                size += f.stat().st_size
                with f.open("rb") as stream:
                    if stream.read(4) != (b"lmgg" if kind(n) == "whisper" else b"GGUF"):
                        valid = False
            key = digest(str(path))
            if not path.is_relative_to(DEST) and ((kind(n) == "whisper") == (folder != ROOT / "models")):
                key = DEFAULTS.get(n, key)
            rows.append(
                dict(
                    id=key,
                    kind=kind(n),
                    name=n,
                    size=size,
                    valid=valid,
                    parts=len(parts),
                    path=str(path),
                )
            )
    return rows


def resolve(k, d):
    for row in inventory():
        if row["kind"] == k and row["id"] == d[k] and row["valid"]:
            return Path(row["path"])
    raise ValueError("モデルが未取得、形式不一致、または分割ファイルが不足しています")


def compatible(d):
    resolve("model", d)
    resolve("whisper", d)
    for k, on in [("draft", "mtp"), ("projector", "vision")]:
        if d[on]:
            f = resolve(k, d)
            if d["model"] == "gemma" and d[k] == "builtin":
                continue
            if (
                d[k] == "builtin"
                or d["model"] == "gemma"
                or f.parent != resolve("model", d).parent
                or not f.is_relative_to(DEST)
            ):
                raise ValueError(
                    "同じ配布元・リビジョンの補助モデルを指定するか、MTP・画像理解をオフにしてください"
                )


def launch(d):
    compatible(d)
    ini = (ROOT / "config/models.ini").read_text()
    env = dict(os.environ, LLAMA_CACHE=str(ROOT / "runtime/llama-cache"))
    env.pop("LLAMA_ARG_MMPROJ", None)
    if d["vision"]:
        env["LLAMA_ARG_MMPROJ"] = str(resolve("projector", d))
    values = {
        "model": resolve("model", d).relative_to(ROOT),
        "ctx-size": d["ctx"],
        "cache-type-k": d["cache"],
        "cache-type-v": d["cache"],
        "batch-size": d["batch"],
        "ubatch-size": min(512, d["batch"]),
        "flash-attn": d["flash"],
        "n-gpu-layers": {"全層": 99, "自動": "auto", "層数指定": d["layers"]}[d["gpu"]],
        "reasoning": "on" if d["thinking"] else "off",
        "chat-template-kwargs": json.dumps({"enable_thinking": d["thinking"]}),
        "temp": d["temp"],
        "top-p": d["topP"],
        "top-k": d["topK"],
        "min-p": d["minP"],
    }
    if d["mtp"]:
        values["spec-draft-model"] = resolve("draft", d).relative_to(ROOT)
    else:
        ini = re.sub("^spec-.*\n", "", ini, flags=re.M)
    for k, v in values.items():
        ini = re.sub("^" + k + " = .*", k + " = " + str(v), ini, flags=re.M)
    file = p.HOME / "active.ini"
    p.atomic(file, ini)
    return [
        str(ROOT / "runtime/llama-b12991/llama-server"),
        "--host",
        "127.0.0.1",
        "--port",
        "8080",
        "--offline",
        "--no-ui",
        "--cors-origins",
        "localhost",
        "--models-max",
        "1",
        "--threads-http",
        "4",
        "--metrics",
        "--models-preset",
        str(file),
    ], env


def keychain(action="get", token=""):
    import ctypes as c

    sec = c.CDLL("/System/Library/Frameworks/Security.framework/Security")
    cf = c.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    service = b"BROWNIE Voice Hugging Face"
    user = b"read-only"
    args = (None, len(service), service, len(user), user)
    count = c.c_uint32()
    buf = c.c_void_p()
    item = c.c_void_p()
    result = sec.SecKeychainFindGenericPassword(*args, c.byref(count), c.byref(buf), c.byref(item))
    try:
        if result not in (0, -25300):
            raise ValueError("キーチェーンにアクセスできません")
        if action == "get":
            return c.string_at(buf, count.value).decode() if not result else ""
        if action == "remove":
            if not result and sec.SecKeychainItemDelete(item):
                raise ValueError("削除できません")
            return
        raw = token.encode()
        rc = (
            sec.SecKeychainAddGenericPassword(*args, len(raw), raw, None)
            if result
            else sec.SecKeychainItemModifyAttributesAndData(item, None, len(raw), raw)
        )
        if rc:
            raise ValueError("キーチェーンに保存できません")
    finally:
        if buf.value:
            sec.SecKeychainItemFreeContent(None, buf)
        if item.value:
            cf.CFRelease(item)


BASE = "https://huggingface.co"


async def api(client, endpoint, token=""):
    async with client.get(
        BASE + "/api/" + endpoint,
        headers={"Authorization": "Bearer " + token} if token else {},
        allow_redirects=False,
        timeout=25,
    ) as r:
        if r.status != 200:
            raise ValueError("Hugging Face のアクセス権・モデル名を確認してください")
        return await r.json()


def repo_id(s):
    if s.startswith(BASE + "/"):
        s = s[len(BASE) + 1 :].split("/resolve/")[0].split("/blob/")[0].strip("/")
    if not re.fullmatch(r"[\w-][\w.-]*/[\w-][\w.-]*", s):
        raise ValueError("作者名/モデル名 または Hugging Face のURLを入力してください")
    return s


jobs = {}
tasks = {}
offers = {}


async def catalog(client, q):
    token = await asyncio.to_thread(keychain) if q.get("private") is True else ""
    query = q["query"].strip()
    if not 1 <= len(query) <= 240:
        raise ValueError("検索語を入力してください")
    if q.get("private") and not token:
        raise ValueError("トークンが未登録です")
    if "/" not in query:
        items = await api(
            client,
            "models?" + url.urlencode(dict(search=query, limit=20, sort="downloads", direction=-1)),
            token,
        )
        return dict(repos=[r["id"] for r in items])
    repo = repo_id(query)
    obj = await api(client, "models/" + repo + "?blobs=true", token)
    rev = obj["sha"]
    if not re.fullmatch("[a-f0-9]{40}", rev):
        raise ValueError("リビジョン不明")
    rows = []
    siblings = {r["rfilename"]: r for r in obj["siblings"]}
    for file in siblings:
        n = Path(file).name
        if (
            not kind(n)
            or not re.fullmatch(r"[\w.+/-]+", file)
            or any(s.startswith(".") or not s for s in file.split("/"))
        ):
            continue
        parts = split(file)
        if not parts:
            continue
        files = []
        for part in parts:
            info = siblings.get(part, {}).get("lfs") or {}
            if not re.fullmatch("[a-f0-9]{64}", info.get("sha256", "")) or not info.get("size"):
                break
            files.append(dict(file=part, sha=info["sha256"], size=info["size"]))
        if len(files) != len(parts):
            continue
        key = digest(repo + rev + file)
        item = dict(
            id=key,
            repo=repo,
            rev=rev,
            files=files,
            name=file,
            size=sum(f["size"] for f in files),
            kind=kind(n),
            private=bool(token),
        )
        offers[key] = item
        rows.append(item)
    while len(offers) > 2000:
        offers.pop(next(iter(offers)))
    return dict(
        files=rows[:500],
        repo=repo,
        license=(obj.get("cardData") or {}).get("license", "未記載"),
        tags=obj.get("tags", [])[:30],
    )


def save():
    p.atomic(p.HOME / "jobs.json", jobs)


def restore():
    path = p.HOME / "jobs.json"
    if path.is_file():
        jobs.update(json.loads(path.read_text()))
        for job in jobs.values():
            if job["state"] == "取得中":
                job["state"] = "一時停止"


def checksum(file):
    with file.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


async def download(j):
    import aiohttp

    try:
        folder = DEST / digest(j["repo"] + j["rev"] + str(Path(j["name"]).parent))
        folder.mkdir(exist_ok=True, parents=True, mode=0o700)
        if folder.resolve() != folder:
            raise ValueError()
        token = await asyncio.to_thread(keychain) if j["private"] else ""
        j.update(done=0, speed=0)
        async with aiohttp.ClientSession(
            trust_env=False,
            auto_decompress=False,
            timeout=aiohttp.ClientTimeout(total=None, sock_read=60, connect=20),
        ) as client:
            for info in j["files"]:
                out = folder / Path(info["file"]).name
                tmp = folder / ("." + out.name + ".part")
                if out.is_symlink() or tmp.is_symlink():
                    raise ValueError()
                if out.exists():
                    if await asyncio.to_thread(checksum, out) != info["sha"]:
                        raise ValueError()
                    j["done"] += info["size"]
                    continue
                start = tmp.stat().st_size if tmp.exists() else 0
                j["done"] += start
                begin = time.monotonic()
                uri = BASE + "/" + j["repo"] + "/resolve/" + j["rev"] + "/" + url.quote(info["file"])
                if start < info["size"]:
                    for _ in range(6):
                        u = url.urlsplit(uri)
                        if (
                            u.scheme != "https"
                            or u.port not in (None, 443)
                            or u.username
                            or not (
                                u.hostname == "huggingface.co"
                                or u.hostname.endswith((".hf.co", ".huggingface.co"))
                            )
                        ):
                            raise ValueError()
                        headers = {"Accept-Encoding": "identity"}
                        if token and u.hostname == "huggingface.co":
                            headers["Authorization"] = "Bearer " + token
                        if start:
                            headers["Range"] = f"bytes={start}-"
                        async with client.get(uri, headers=headers, allow_redirects=False) as r:
                            if r.status in (301, 302, 303, 307, 308):
                                uri = url.urljoin(uri, r.headers["Location"])
                                continue
                            if r.status not in (200, 206):
                                raise ValueError()
                            if r.status == 200:
                                j["done"] -= start
                                start = 0
                            if r.status == 206 and not r.headers.get("Content-Range", "").startswith(
                                f"bytes {start}-"
                            ):
                                raise ValueError()
                            with tmp.open("ab" if start else "wb") as f:
                                async for chunk in r.content.iter_chunked(262144):
                                    if f.tell() + len(chunk) > info["size"]:
                                        raise ValueError()
                                    f.write(chunk)
                                    j["done"] += len(chunk)
                                    j["speed"] = int(
                                        (f.tell() - start) / max(0.01, time.monotonic() - begin)
                                    )
                            break
                if (
                    tmp.stat().st_size != info["size"]
                    or await asyncio.to_thread(checksum, tmp) != info["sha"]
                ):
                    tmp.unlink()
                    raise ValueError()
                tmp.rename(out)
        j["state"] = "完了"
    except asyncio.CancelledError:
        j["state"] = "一時停止"
        raise
    except Exception:
        j["state"] = "取得・検証失敗"
    finally:
        save()


async def manage(q):
    key = q["id"]
    if q["action"] == "download":
        j = jobs.get(key) or offers[key]
        if any(not t.done() for t in tasks.values()):
            raise ValueError("他のダウンロードが進行中です")
        if j["size"] - j.get("done", 0) + 2 * 1024**3 > shutil.disk_usage(ROOT).free:
            raise ValueError("空き容量が不足しています")
        jobs[key] = j
        j["state"] = "取得中"
        save()
        tasks[key] = asyncio.create_task(download(j))
    else:
        if key in tasks:
            tasks[key].cancel()
            await asyncio.gather(tasks[key], return_exceptions=True)
        if q["action"] == "cancel":
            j = jobs.pop(key)
            folder = DEST / digest(j["repo"] + j["rev"] + str(Path(j["name"]).parent))
            if folder.resolve() == folder:
                for f in j["files"]:
                    (folder / ("." + Path(f["file"]).name + ".part")).unlink(missing_ok=True)
        else:
            jobs[key]["state"] = "一時停止"
        save()
    return list(jobs.values())


def inspect_candidate(d):
    path = resolve("model", d)
    row = next(r for r in inventory() if r["path"] == str(path))
    if row["size"] > 24 * 1024**3:
        raise ValueError("このMacで読み込むにはモデルが大きすぎます")
    for name in split(path.name):
        with (path.parent / name).open("rb") as f:
            if f.read(4) != b"GGUF" or int.from_bytes(f.read(4), "little") not in (2, 3):
                raise ValueError("対応するGGUF形式ではありません")


def import_local(name):
    """Copy only complete model sets explicitly named by the owner."""
    if not re.fullmatch(r"[\w+-][\w.+-]{1,220}", name) or not kind(name) or not split(name):
        raise ValueError("先頭ファイルの名前だけ入力してください")
    folder = Path.home() / "Downloads"
    if folder.resolve() != folder:
        raise ValueError("ダウンロードフォルダを確認してください")
    sources = [folder / f for f in split(name)]
    total = 0
    for src in sources:
        if src.is_symlink() or not src.is_file():
            raise ValueError("ダウンロード内にファイルが揃っていません")
        with src.open("rb") as f:
            if f.read(4) != (b"lmgg" if kind(name) == "whisper" else b"GGUF"):
                raise ValueError("モデル形式が異なります")
        total += src.stat().st_size
    if total + 2 * 1024**3 > shutil.disk_usage(ROOT).free:
        raise ValueError("空き容量が不足しています")
    import tempfile

    DEST.mkdir(parents=True, exist_ok=True, mode=0o700)
    if DEST.resolve() != DEST:
        raise ValueError()
    target = DEST / digest("local:" + name)
    if target.exists():
        raise ValueError("同名のモデルを取り込み済みです")
    with tempfile.TemporaryDirectory(dir=p.HOME) as tmp:
        for src in sources:
            out = Path(tmp) / src.name
            with (
                os.fdopen(os.open(src, os.O_RDONLY | os.O_NOFOLLOW), "rb") as inp,
                out.open("xb") as dest,
            ):
                shutil.copyfileobj(inp, dest, 1024 * 1024)
            if checksum(out) != checksum(src):
                raise ValueError("コピーの照合に失敗しました")
        Path(tmp).rename(target)
    return True
