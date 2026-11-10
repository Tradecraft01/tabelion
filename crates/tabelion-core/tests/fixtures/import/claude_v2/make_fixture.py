#!/usr/bin/env python3
"""Write the synthetic Claude v2 export (SPEC-05b) next to this script.

Run: python3 -I make_fixture.py   (deterministic: fixed zip timestamps, sorted entries)

Output:
  export/manifest.json (the real shape: instructions, created_at, total_files, data_files[
    {batch_index, export_url, category, part, filename}]) + 8 part zips named
    <category>-<part:03d>.zip (the 7 categories; conversations in two parts)
  claude_v2_export.zip   the same files in one zip (nested part zips)
  expected_memories.json the atomic facts of the memories file (acceptance: >= 90 % found)

No real data: the people, ids and texts are invented. Parts other than conversations and
memories carry the sentinel "Secret Corp", which no candidate may ever contain (those parts
are not read).
"""
import io
import json
import os
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "export")
TS = (2026, 10, 30, 12, 0, 0)

MEMORY_ID = "7f3c1a2e-5b6d-4e8f-9a01-23456789abcd"
PROSE = """**Work context**

Alex Doe is a senior software engineer at Acme Robotics in Bilbao. Alex leads the perception team and mentors two junior developers. Alex prefers Rust for backend services and uses Python for data tooling at work. Alex is preparing a talk on sensor fusion for RustConf.

**Personal context**

Alex lives in Bilbao with their partner Jordan and their daughter Maya. Alex is vegetarian and is allergic to penicillin. Alex's dentist is Dr. Ruiz at Clínica Sonrisa. Alex runs half marathons and trains on Tuesday mornings. Alex speaks Spanish, Basque and English. Jordan works as a nurse at Hospital Cruces.

**Top of mind**

Alex is saving for a flat and has a mortgage pre-approval from Kutxabank. Alex's email is alex.doe@example.com. Alex's phone number is +34 600 123 456.

**Preferences**

Alex prefers concise answers with code examples. Alex dislikes meetings before 10am.
"""
EXPECTED = [
    "Alex Doe is a senior software engineer at Acme Robotics in Bilbao",
    "Alex leads the perception team",
    "Alex mentors two junior developers",
    "Alex prefers Rust for backend services",
    "Alex uses Python for data tooling at work",
    "Alex is preparing a talk on sensor fusion for RustConf",
    "Alex lives in Bilbao with their partner Jordan and their daughter Maya",
    "Alex is vegetarian",
    "Alex is allergic to penicillin",
    "Alex's dentist is Dr. Ruiz at Clínica Sonrisa",
    "Alex runs half marathons",
    "Alex trains on Tuesday mornings",
    "Alex speaks Spanish, Basque and English",
    "Alex is saving for a flat",
    "Alex has a mortgage pre-approval from Kutxabank",
    "Alex's email is alex.doe@example.com",
    "Alex's phone number is +34 600 123 456",
    "Alex prefers concise answers with code examples",
    "Alex dislikes meetings before 10am",
]


def conv(uuid, name, msgs):
    return {
        "uuid": uuid,
        "name": name,
        "created_at": "2026-10-01T09:00:00Z",
        "updated_at": "2026-10-01T09:30:00Z",
        "account": {"uuid": "acc-0001"},
        "chat_messages": [
            {
                "uuid": f"{uuid}-m{i}",
                "sender": sender,
                "text": text,
                "content": [{"type": "text", "text": text}],
                "created_at": f"2026-10-01T09:{i:02d}:00Z",
            }
            for i, (sender, text) in enumerate(msgs)
        ],
    }


C_WORK = conv("c0000001-0000-4000-8000-000000000001", "Perception latency", [
    ("human", "I'm uploading the log file now. My concern is the latency on the perception pipeline."),
    ("assistant", "I am happy to help. My suggestion is to profile the fusion step."),
    ("human", "I work at Acme Robotics. I prefer dark mode in every editor. I did 4 sets of squats today."),
])
C_DRAFT = conv("c0000002-0000-4000-8000-000000000002", "Landlord reply", [
    ("human", "Write a reply to my landlord: \"Dear Mr Smith, I am a tenant who always pays on time. My rent is 900 euros.\""),
    ("assistant", "Here is a draft."),
])
C_SLEEP = conv("c0000003-0000-4000-8000-000000000003", "Build fix", [
    ("human", "I slept 5 hours last night. My goal here is to fix the build."),
])
# Someone else using the account: Jordan (the partner), a nurse.
C_MIXED = conv("c0000004-0000-4000-8000-000000000004", "Night shift rota", [
    ("human", "I'm a nurse at Hospital Cruces and I work night shifts. I prefer tea to coffee."),
    ("assistant", "Night shifts are hard. Let's plan your rota."),
    ("human", "My shift starts at 9pm. I live in Getxo."),
])
C_ROLEPLAY = conv("c0000005-0000-4000-8000-000000000005", "Pirates", [
    ("human", "Pretend you are a pirate captain and I am your first mate. I am a ship's cook from Lisbon."),
    ("assistant", "Arr!"),
])


def zbytes(entries):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
        for name in sorted(entries):
            info = zipfile.ZipInfo(name, TS)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            data = entries[name]
            z.writestr(info, data if isinstance(data, bytes) else data.encode())
    return buf.getvalue()


def j(v):
    return json.dumps(v, indent=2, ensure_ascii=False) + "\n"


SECRET = "SENTINEL: I work at Secret Corp and I am a spy."
# (category, part, entries). File name: "<category>-<part:03d>.zip", as in the real export
# ("conversations-000.zip"); conversations span two parts.
PARTS = [
    ("light_metadata", 0, {"users.json": j([{"uuid": "acc-0001", "full_name": "Alex Doe", "email_address": "alex.doe@example.com", "note": SECRET}])}),
    ("projects", 0, {"projects/p-1.json": j({"uuid": "p-1", "name": "Robot", "docs": [{"content": SECRET}]})}),
    ("conversations", 0, {"conversations.json": j([C_WORK, C_DRAFT, C_SLEEP])}),
    ("conversations", 1, {
        f"conversations/{c['uuid']}.json": j(c) for c in [C_MIXED, C_ROLEPLAY]
    }),
    ("memories", 0, {f"memories/{MEMORY_ID}.json": j({"conversations_memory": PROSE})}),
    ("design_chats", 0, {"design_chats.json": j([conv("d-1", "Logo", [("human", SECRET)])])}),
    ("claude_code_cloud", 0, {"sessions/s-1.json": j({"messages": [{"role": "user", "text": SECRET}]})}),
    ("feedback", 0, {"feedback.json": j([{"comment": SECRET}])}),
]


def filename(category, part):
    return f"{category}-{part:03d}.zip"


def main():
    os.makedirs(OUT, exist_ok=True)
    for old in os.listdir(OUT):
        if old.endswith(".zip"):
            os.remove(os.path.join(OUT, old))
    blobs = {filename(c, p): zbytes(entries) for c, p, entries in PARTS}
    # The real manifest's shape (verified 2026-11-05); the URLs are placeholders and are
    # never fetched.
    manifest = {
        "instructions": "Download each file in data_files. Synthetic test export; no real data.",
        "created_at": "2026-10-30T12:00:00Z",
        "total_files": len(PARTS),
        "data_files": [
            {
                "batch_index": i,
                "export_url": f"https://example.invalid/export/{filename(c, p)}?signature=test",
                "category": c,
                "part": p,
                "filename": filename(c, p),
            }
            for i, (c, p, _) in enumerate(PARTS)
        ],
    }
    for n, b in blobs.items():
        with open(os.path.join(OUT, n), "wb") as f:
            f.write(b)
    with open(os.path.join(OUT, "manifest.json"), "w") as f:
        f.write(j(manifest))
    outer = dict(blobs)
    outer["manifest.json"] = j(manifest)
    with open(os.path.join(HERE, "claude_v2_export.zip"), "wb") as f:
        f.write(zbytes(outer))
    with open(os.path.join(HERE, "expected_memories.json"), "w") as f:
        f.write(j(EXPECTED))


if __name__ == "__main__":
    main()
