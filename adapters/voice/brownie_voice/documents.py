"""Extract text from local, untrusted attachments without running macros."""
import re
import zipfile
from xml.etree import ElementTree as ET

OFFICE = {"docx", "xlsx", "pptx"}
TEXT = set(
    "txt md csv tsv json jsonl py js jsx ts tsx yaml yml swift rs go java c cpp h rb css html xml sql log sh toml ini".split()
)
LIMIT = 128 * 1024**2
def document(path, ext):
    if ext in TEXT:
        if path.stat().st_size > LIMIT:
            raise ValueError()
        raw = path.read_bytes()
        if b"\0" in raw:
            raise ValueError("テキスト形式を確認してください")
        try:
            return raw.decode("utf-8-sig")
        except UnicodeDecodeError:
            return raw.decode("cp932")
    with zipfile.ZipFile(path) as z:
        if len(z.infolist()) > 12000 or sum(x.file_size for x in z.infolist()) > LIMIT:
            raise ValueError("展開後の容量が大きすぎます")

        def tree(name):
            buf = z.read(name)
            if b"<!DOCTYPE" in buf.upper() or b"\x00" in buf:
                raise ValueError()
            return ET.fromstring(buf)

        def text(node):
            return "".join(t.text or "" for t in node.iter() if t.tag.endswith("}t"))

        if ext == "docx":
            return "\n".join(text(p) for p in tree("word/document.xml").iter() if p.tag.endswith("}p"))

        def numbered(regex):
            return sorted(
                (s for s in z.namelist() if re.fullmatch(regex, s)),
                key=lambda s: int(re.search(r"\d+", s).group()),
            )

        if ext == "pptx":
            return "\n".join(
                s + "\n" + "\n".join(text(p) for p in tree(s).iter() if p.tag.endswith("}p"))
                for s in numbered(r"ppt/slides/slide\d+\.xml")
            )
        shared = (
            [text(e) for e in tree("xl/sharedStrings.xml")]
            if "xl/sharedStrings.xml" in z.namelist()
            else []
        )
        out = []
        for name in numbered(r"xl/worksheets/sheet\d+\.xml"):
            out.append(name)
            for row in tree(name).iterfind(".//{*}row"):
                cells = []
                for c in row.iterfind("{*}c"):
                    val = c.findtext("{*}v") or text(c)
                    if c.get("t") == "s":
                        val = shared[int(val)]
                    cells.append(c.get("r", "") + "=" + val)
                out.append("\t".join(cells))
        return "\n".join(out)
