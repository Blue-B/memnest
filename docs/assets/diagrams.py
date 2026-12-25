#!/usr/bin/env python3
"""Draws the architecture diagrams as SVG: two languages, light and dark.

Run it after changing a diagram: python3 docs/assets/diagrams.py
"""
from html import escape
from pathlib import Path

OUT = Path(__file__).parent
SANS = "-apple-system,BlinkMacSystemFont,'Segoe UI','Noto Sans KR','Apple SD Gothic Neo','Malgun Gothic',Helvetica,Arial,sans-serif"
MONO = "ui-monospace,SFMono-Regular,Menlo,Consolas,'Noto Sans KR',monospace"
THEMES = {
    "light": dict(ink="#18212a", sub="#5b6670", line="#8b969f", box="#ffffff", edge="#cfd6db", group="#f6f8f9",
                  accent="#2f8f6b", accent_bg="#eef8f3", lock="#a8691d", lock_bg="#fdf6ec"),
    "dark": dict(ink="#e9e6df", sub="#9aa5ad", line="#76828b", box="#161d22", edge="#39444c", group="#11171b",
                 accent="#8ecfb2", accent_bg="#14241f", lock="#e0b072", lock_bg="#251d12"),
}


class Canvas:
    def __init__(self, width, height, theme, title):
        self.c, self.size, self.title, self.parts = THEMES[theme], (width, height), title, []

    def text(self, x: float, y: float, value: str, size: float = 14, color="ink", anchor="middle", weight=400, mono=False):
        family = f' font-family="{MONO}"' if mono else ""
        self.parts.append(f'<text x="{x}" y="{y}" font-size="{size}" fill="{self.c[color]}" text-anchor="{anchor}"'
                          f' font-weight="{weight}"{family}>{escape(value)}</text>')

    def group(self, x, y, w, h, label, mono=False, sub=None):
        self.parts.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="10" fill="{self.c["group"]}"'
                          f' stroke="{self.c["edge"]}" stroke-width="1.25"/>')
        self.text(x + 16, y + 25, label, 14, "ink", "start", 600, mono)
        if sub:
            self.text(x + 16, y + 44, sub, 12.5, "sub", "start")

    def box(self, x, y, w, h, title, *subs, kind="box", mono=False):
        fill, edge, width = {"box": ("box", "edge", 1.25), "accent": ("accent_bg", "accent", 1.6),
                             "lock": ("lock_bg", "lock", 1.6)}[kind]
        self.parts.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="7" fill="{self.c[fill]}"'
                          f' stroke="{self.c[edge]}" stroke-width="{width}"/>')
        top = y + h / 2 - 9 * len(subs) + 5
        self.text(x + w / 2, top, title, 15, weight=600, mono=mono)
        for i, sub in enumerate(subs):
            self.text(x + w / 2, top + 19 + 17 * i, sub, 12.5, "sub")

    def arrow(self, path, label="", at: tuple[float, float] = (0, 0), anchor="middle", dashed=False):
        dash = ' stroke-dasharray="4 4"' if dashed else ""
        self.parts.append(f'<path d="{path}" fill="none" stroke="{self.c["line"]}" stroke-width="1.5"{dash}'
                          ' marker-end="url(#a)"/>')
        if label:
            self.text(at[0], at[1], label, 12.5, "sub", anchor)

    def svg(self):
        w, h = self.size
        return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img"'
                f' font-family="{SANS}"><title>{escape(self.title)}</title><defs><marker id="a" viewBox="0 0 10 10"'
                ' refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto">'
                f'<path d="M1 1L9 5L1 9z" fill="{self.c["line"]}"/></marker></defs>' + "".join(self.parts) + "</svg>\n")


def architecture(theme, t):
    d = Canvas(960, 560, theme, t("memnest architecture", "memnest 전체 구조"))
    # Agents
    d.box(16, 24, 220, 72, "Claude Code, Codex", t("MCP and prompt hook", "MCP, 프롬프트 훅"))
    d.box(16, 112, 220, 72, "pi", t("extension over HTTP", "확장 프로그램(HTTP)"))
    d.box(16, 200, 220, 72, t("Cursor, other clients", "Cursor, 그 밖의 도구"), "MCP")
    d.box(16, 288, 220, 72, t("ChatGPT, Claude, Grok", "ChatGPT, Claude, Grok"), t("web, through a read-only gateway", "웹, 읽기 전용 게이트웨이"))
    # Capture
    d.box(16, 440, 220, 80, t("Session files", "세션 파일"), t("JSONL written by Claude", "Claude Code, Codex, pi가"), t("Code, Codex and pi", "남기는 JSONL"))
    d.box(336, 440, 284, 80, "memnest watch", t("checks every 5 seconds,", "5초마다 확인하고"), t("sends new messages", "새 메시지를 보냄"), mono=True)
    d.arrow("M236 480H330")
    # Server
    d.group(320, 24, 316, 350, t("memnest server", "memnest 서버"), sub="Rust, axum, 127.0.0.1:3111")
    d.box(336, 84, 284, 58, t("Access check", "접근 확인"), t("origin, token, project grants", "출처, 토큰, 프로젝트 권한"))
    d.box(336, 156, 136, 50, "HTTP API", "JSON")
    d.box(484, 156, 136, 50, "MCP", "POST /mcp")
    d.box(336, 220, 284, 62, t("Operations", "처리"), t("save, search, task cards, vault", "저장, 검색, 작업 카드, 금고"), kind="accent")
    d.box(336, 296, 136, 62, t("Embedder", "임베딩"), "e5-base, ONNX")
    d.box(484, 296, 136, 62, t("Ranking", "순위 계산"), "kNN, BM25, RRF")
    for y in (60, 148, 236, 324):
        d.arrow(f"M236 {y}H314")
    d.arrow("M478 440V380", t("new messages", "새 메시지"), (488, 414), "start")
    # Data
    d.group(720, 24, 224, 390, "~/.memnest", mono=True)
    d.box(736, 62, 192, 88, "memory.db", t("SQLite: conversations,", "SQLite: 대화, 기억,"), t("memories, cards, vault", "작업 카드, 금고"), kind="accent", mono=True)
    d.box(736, 164, 192, 62, "text_index", t("Tantivy, BM25", "Tantivy, BM25"), mono=True)
    d.box(736, 240, 192, 62, "vectors", t("768 dimensions, cosine", "768차원, 코사인"), mono=True)
    d.box(736, 316, 192, 78, "models", "multilingual-e5-base", t("runs on the CPU", "CPU에서 실행"), mono=True)
    d.arrow("M636 106H730")
    d.arrow("M636 195H730")
    d.arrow("M636 271H730")
    d.arrow("M730 350H642", dashed=True)
    d.box(720, 440, 224, 80, "~/.memnest.backups", t("one compressed copy a day", "하루 한 번 압축 백업"), mono=True)
    d.arrow("M832 414V434")
    return d


def search(theme, t):
    d = Canvas(860, 800, theme, t("How a search runs", "검색 과정"))
    d.box(270, 16, 320, 60, t("Question", "질문"), t("“why did we drop Redis?”", "“Redis를 왜 뺐더라?”"))
    d.arrow("M350 76V96H215V116")
    d.arrow("M510 76V96H645V116")
    d.group(30, 122, 370, 262, t("By meaning", "의미로 찾기"))
    d.box(50, 162, 330, 82, t("Embedding", "임베딩"), "multilingual-e5-base", t("one vector of 768 numbers", "숫자 768개짜리 벡터 하나"))
    d.box(50, 282, 330, 82, t("Exact kNN", "정확한 kNN"), t("cosine distance to every vector in scope", "범위 안의 모든 벡터와 코사인 거리 비교"), t("80 nearest", "가장 가까운 80개"), kind="accent")
    d.arrow("M215 244V276")
    d.group(460, 122, 370, 262, t("By words", "단어로 찾기"))
    d.box(480, 162, 330, 82, t("Tokens", "단어 분리"), t("lowercase words,", "소문자로 맞추고"), t("Korean particles handled", "한국어 조사를 처리"))
    d.box(480, 282, 330, 82, "BM25", t("Tantivy inverted index", "Tantivy 역색인"), t("80 best matches", "가장 잘 맞는 80개"), kind="accent")
    d.arrow("M645 244V276")
    d.arrow("M215 384V404H380V424")
    d.arrow("M645 384V404H480V424")
    d.box(230, 430, 400, 70, t("Merge the two lists: RRF", "두 목록 합치기: RRF"), t("by rank, k = 10, words count half", "순위로 합침, k = 10, 단어 쪽은 절반 비중"))
    d.arrow("M430 500V520")
    d.box(230, 526, 400, 88, t("Adjust the order", "순서 조정"), t("matching neighbour turn, shared words,", "앞뒤 대화, 겹치는 단어,"), t("importance, kind, age", "중요도, 종류, 오래된 정도"))
    d.arrow("M430 614V634")
    d.box(230, 640, 400, 62, t("Drop near-duplicates: MMR", "비슷한 결과 솎기: MMR"), "λ = 0.5")
    d.arrow("M430 702V722")
    d.box(270, 728, 320, 56, t("Results with record IDs", "기록 ID가 붙은 결과"), t("3 by default", "기본 3개"))
    return d


def server(theme, t):
    d = Canvas(960, 690, theme, t("Inside the memnest server", "memnest 서버 내부"))
    d.box(30, 16, 250, 64, "HTTP API", t("JSON, any client", "JSON, 모든 클라이언트"))
    d.box(310, 16, 250, 64, t("MCP over HTTP", "HTTP 기반 MCP"), "POST /mcp, JSON-RPC")
    d.box(680, 16, 250, 64, t("MCP over stdio", "stdio 기반 MCP"), "memnest --mcp")
    d.arrow("M155 80V106")
    d.arrow("M435 80V106")
    d.group(30, 112, 530, 142, t("Access check, one of three modes", "접근 확인, 세 방식 중 하나"))
    d.box(46, 152, 156, 86, t("Local", "로컬"), t("default, blocks", "기본값, 다른 웹의"), t("other web origins", "요청을 막음"))
    d.box(217, 152, 156, 86, t("Token", "토큰"), "MEMNEST_TOKEN", t("for every request", "모든 요청에 필요"))
    d.box(388, 152, 156, 86, t("Policy", "정책"), t("named users,", "사용자별 토큰,"), t("project grants", "프로젝트 권한"))
    d.arrow("M295 254V280")
    d.arrow("M805 80V280", t("same OS user,", "같은 OS 사용자라"), (795, 176), "end")
    d.text(795, 193, t("no check", "확인하지 않음"), 12.5, "sub", "end")
    d.group(30, 286, 900, 136, t("Operations", "처리"))
    d.box(46, 326, 206, 80, t("Memories", "기억"), t("save, search, read,", "저장, 검색, 읽기,"), t("update, delete", "수정, 삭제"), kind="accent")
    d.box(267, 326, 206, 80, t("Task cards", "작업 카드"), t("save, list, open, done", "저장, 목록, 열기, 완료"), kind="accent")
    d.box(488, 326, 206, 80, t("Vault", "금고"), t("needs a token over HTTP", "HTTP에서는 토큰 필요"), kind="lock")
    d.box(709, 326, 206, 80, t("Status", "상태"), "health, stats, audit")
    d.arrow("M480 422V448")
    d.group(30, 454, 900, 126, t("Shared state in one process", "한 프로세스가 함께 쓰는 상태"))
    d.box(46, 494, 206, 70, "SQLite", t("connection pool, WAL", "연결 풀, WAL"))
    d.box(267, 494, 206, 70, t("Vectors", "벡터"), t("kept in memory", "메모리에 올려 둠"))
    d.box(488, 494, 206, 70, t("Keyword index", "키워드 색인"), "Tantivy")
    d.box(709, 494, 206, 70, t("Embedding model", "임베딩 모델"), t("unloads after 15 idle minutes", "15분 쉬면 내림"))
    d.box(30, 610, 290, 64, t("Lifecycle", "보존 기간 관리"), t("once a day, trash and expiry", "하루 한 번, 휴지통과 만료 정리"))
    d.box(335, 610, 290, 64, t("Daily backup", "매일 백업"), t("checks every hour", "한 시간마다 확인"))
    d.box(640, 610, 290, 64, t("Writer lock", "쓰기 잠금"), t("one process per data directory", "데이터 폴더마다 프로세스 하나"))
    return d


def storage(theme, t):
    d = Canvas(960, 620, theme, t("How data is stored", "데이터가 저장되는 구조"))
    d.text(16, 30, t("Conversations and memories", "대화와 기억"), 15, "ink", "start", 600)
    d.box(16, 48, 190, 78, t("Conversations", "대화"), t("from memnest watch,", "memnest watch가 보냄,"), t("up to 8,000 characters", "한 조각 최대 8,000자"))
    d.box(16, 142, 190, 78, t("Memories, task cards", "기억, 작업 카드"), t("saved by you", "사용자나 에이전트가"), t("or an agent", "저장"))
    d.box(250, 92, 150, 84, t("Redact", "가리기"), t("known key and", "키와 비밀번호"), t("password patterns", "형태를 지움"))
    d.box(436, 92, 130, 84, t("Embed", "임베딩"), t("first 512", "앞 512"), t("tokens", "토큰"))
    d.arrow("M206 87H228V122H244")
    d.arrow("M206 181H228V146H244")
    d.arrow("M400 134H430")
    # Database
    d.group(600, 16, 200, 588, "memory.db", mono=True, sub="SQLite")
    d.box(616, 80, 168, 108, "chunks", t("text as written,", "쓰인 그대로의 글,"), t("vector, metadata", "벡터, 부가 정보"), t("not encrypted", "암호화하지 않음"), kind="accent", mono=True)
    d.box(616, 206, 168, 70, "index_queue", t("same transaction", "같은 트랜잭션"), mono=True)
    d.arrow("M700 188V200")
    d.box(616, 294, 168, 74, t("Other tables", "그 밖의 표"), t("workspaces, jobs,", "작업공간, 작업 기록,"), t("deletion marks", "삭제 표시"))
    d.box(616, 440, 168, 108, "secrets", t("value encrypted;", "값은 암호화,"), t("name and note", "이름과 메모는"), t("readable", "그대로"), kind="lock", mono=True)
    d.arrow("M566 134H610")
    # Indexes
    d.box(840, 150, 106, 70, "text_index", "BM25", mono=True)
    d.box(840, 262, 106, 70, "vectors", "kNN", mono=True)
    d.arrow("M784 232H812V185H834")
    d.arrow("M784 250H812V297H834")
    d.text(893, 356, t("rebuilt from", "memory.db로"), 12.5, "sub")
    d.text(893, 373, t("memory.db", "다시 만듦"), 12.5, "sub")
    # Vault
    d.parts.append(f'<path d="M16 404H584" stroke="{d.c["edge"]}" stroke-width="1.25"/>')
    d.text(16, 434, t("Vault", "금고"), 15, "ink", "start", 600)
    d.box(16, 452, 190, 84, t("Passwords, tokens", "비밀번호, 토큰"), "secret_set", "POST /secrets")
    d.box(250, 452, 150, 84, t("Token check", "토큰 확인"), t("api-token file,", "api-token 파일,"), t("owner-only", "소유자만 읽음"))
    d.box(436, 452, 130, 84, "AES-256-GCM", t("bound to the", "항목 이름에"), t("entry name", "묶임"), kind="lock")
    d.arrow("M206 494H244")
    d.arrow("M400 494H430")
    d.arrow("M566 494H610")
    d.box(250, 558, 150, 46, "master.key", mono=True)
    d.arrow("M400 581H501V542", "Argon2id", (512, 578), "start")
    d.text(816, 487, t("never searched,", "검색에 나오지 않고"), 12.5, "sub", "start")
    d.text(816, 504, t("never indexed", "색인에도 없음"), 12.5, "sub", "start")
    return d


for draw in (architecture, search, server, storage):
    for lang in ("en", "ko"):
        for theme in THEMES:
            suffix = "" if lang == "en" else ".ko"
            canvas = draw(theme, lambda en, ko: en if lang == "en" else ko)
            (OUT / f"{draw.__name__}{suffix}-{theme}.svg").write_text(canvas.svg(), encoding="utf-8")
