---
name: zk-research
description: Research: Internet research, datasheet, docs
allowed-tools: Read, Grep, Glob, Bash, Edit, Write
---

# zk-research — Internet Research for Kernel Engineering

Integrated with `agent-reach`. Start every session with:

```bash
agent-reach doctor --json
```

Use its output to pick backends/platforms. For kernel work, default to sources that have datasheets, driver code, or Rust implementations.

## Research-to-Fix Pipeline

When a bug touches unknown hardware, crates, or errors, follow this order:

1. **Research first** — identify the component/error before changing kernel code.
2. **Find a reference** — datasheet, Linux driver, crate docs, or upstream repo.
3. **Patch minimally** — implement the smallest safe change aligned with the reference.
4. **Validate** — QEMU boot, affected test, or syscall path.

```text
unknown component → research profiles → reference impl → minimal patch → verify
```

### Research Profiles

| Unknown | Research First | Reference Sources | Fix Signal |
|--------|----------------|-------------------|------------|
| Hardware | Datasheet + Linux driver + Rust driver | Vendor PDF, Linux `drivers/`, OSDEV wiki | Register map, IRQ line, DMA constraints |
| Crate/API | Docs + examples + GitHub usage | docs.rs, crates.io, GitHub search | Function signature, safety notes |
| Error pattern | Web search + kernel logs | LKML, Stack Overflow, GitHub issues | Known workaround or upstream fix |

## Kernel-Specific Research Workflows

### "I don't know this hardware"

```bash
# 1. Datasheet
mcporter call 'exa.web_search_exa(query: "<part> datasheet specification", numResults: 5)'
curl -s "https://r.jina.ai/https://<vendor>/datasheet.pdf" > /tmp/<part>.md

# 2. Linux implementation
gh search code "<part> driver" --language c --sort stars --limit 5
mcporter call 'exa.get_code_context_exa(query: "<part> driver Linux", tokensNum: 3000)'

# 3. Rust OS references
gh search repos "rust operating system <part>" --sort stars --limit 5
```

### "I don't know this crate/API"

```bash
# 1. Official docs
curl -s "https://r.jina.ai/https://docs.rs/<crate>/latest" > /tmp/<crate>-docs.md

# 2. Examples + usage
gh search code "use <crate>" --language rust --sort stars --limit 10
mcporter call 'exa.get_code_context_exa(query: "<crate> Rust example usage", tokensNum: 3000)'

# 3. Issue history
gh search issues "<crate>" --state all --limit 10
```

### "I don't know this error pattern"

```bash
# 1. Web search
mcporter call 'exa.web_search_exa(query: "<error> kernel Rust", numResults: 5)'

# 2. Code search
gh search code "<error>" --language rust --sort stars --limit 10

# 3. Local context
grep -R "<error>" ~/Projects/my-os-reorganized -n | head -20
```

### "Which approach is standard?"

```bash
# GitHub code search for dominant pattern
gh search code "pattern <keyword>" --language rust --sort stars --limit 20

# Read canonical example
gh repo view owner/canonical-kernel-repo
gh api repos/owner/repo/contents/path/to/example.rs
```

## Parallel Orchestration Guidance

Use `task` subagents for independent research streams. Spawn one agent per unknown axis:

```bash
task agent:cavecrew-investigator context:"research hardware" assignment:"Find datasheet + Linux driver + Rust references for <part>"
task agent:cavecrew-investigator context:"research crate"    assignment:"Find docs + examples + GitHub usage for <crate>"
```

### Consolidation

1. Collect each subagent's file/line findings into one table.
2. Cross-reference conflicting register maps, API assumptions, or timings.
3. Resolve by preferring: vendor datasheet > Linux mainline > major Rust OS.

### Coordination via IRC

- Broadcast `irc send to:all` when starting parallel research on the same component to avoid duplicate work.
- If one stream finds a blocker, DM the parent/main thread immediately; do not wait for the full batch.

## Research Caching

Save findings to `/tmp/zk-research-<topic>.md` so later tasks reuse them instead of re- researching.

```bash
# Save
write("/tmp/zk-research-<topic>.md", research_content)

# Reuse
read("/tmp/zk-research-<topic>.md")
```

When revisiting a topic:

1. Read the cache first.
2. Search only for changes since cache date.
3. Overwrite cache if findings materially changed.

## Command Reference Table

| Intent | Platform | Backend | Quick Command |
|--------|----------|---------|---------------|
| General search | Web | Exa AI / Jina | `mcporter call 'exa.web_search_exa(...)'` |
| Web reading | Any URL | Jina Reader | `curl -s "https://r.jina.ai/URL"` |
| GitHub | Code/Repos | gh CLI | `gh search repos/repo view/issue/pr` |
| YouTube | Video | yt-dlp | `yt-dlp --write-sub --skip-download` |
| Bilibili | Video | bili-cli | `bili search/video/hot` |
| Twitter/X | Social | twitter-cli | `twitter search/feed/user-posts` |
| Xiaohongshu | Social | opencli/mcp | `opencli xiaohongshu search "..."` |
| Reddit | Social | opencli/rdt | `opencli reddit search "..."` |
| V2EX | Forum | curl API | `curl -s "https://www.v2ex.com/api/..."` |
| Facebook | Social | opencli | `opencli facebook search "..."` |
| Instagram | Social | opencli | `opencli instagram search "..."` |
| LinkedIn | Career | opencli | `opencli linkedin search "..."` |
| 雪球 | Finance | opencli | `opencli xueqiu search "..."` |
| 播客 | Audio | xiaoyuzhou | `~/.agent-reach/tools/xiaoyuzhou/transcribe.sh "URL"` |
| RSS | Feeds | feedparser | `python3 -c "import feedparser; ..."` |
| Code context | Dev | Exa code | `mcporter call 'exa.get_code_context_exa(...)'` |

## Platform Deep Reference

### Web Search (Exa AI)

```bash
mcporter call 'exa.web_search_exa(query: "search terms", numResults: 5)'
mcporter call 'exa.get_code_context_exa(query: "code question", tokensNum: 3000)'
```

Best for: English technical content, kernel concepts, hardware specs.

### Web Reading (Jina Reader)

```bash
curl -s "https://r.jina.ai/https://example.com/article"
```

Best for: Datasheets, docs, blog posts, any webpage.

### GitHub (gh CLI)

```bash
gh search repos "kernel rust" --sort stars --limit 10
gh search code "buddy allocator" --language rust
gh repo view owner/repo
gh issue list -R owner/repo --state open
gh pr view 123 -R owner/repo
gh api repos/owner/repo/contents/path
```

Best for: Reference implementations, upstream issues, Rust OS projects.

### YouTube / Video (yt-dlp)

```bash
yt-dlp --write-sub --write-auto-sub --sub-lang "en" --skip-download -o "/tmp/%(id)s" "URL"
cat /tmp/VIDEO_ID.*.vtt
yt-dlp --dump-json "ytsearch5:rust kernel tutorial"
```

Fallback transcription: `agent-reach transcribe "URL"`.

### Bilibili (bili-cli)

```bash
bili search "内核" --type video -n 5
bili hot -n 10
bili video BV1xx
opencli bilibili subtitle BV1xx
bili audio BV1xx
```

Note: DO NOT use yt-dlp for Bilibili (412 blocked).

### Twitter/X (twitter-cli)

```bash
twitter feed -n 20
twitter tweet URL
twitter user-posts @username -n 20
twitter search "query" -n 10
```

### Xiaohongshu / 小红书

```bash
opencli xiaohongshu search "query" -f yaml
mcporter call 'xiaohongshu.search_feeds(keyword: "query")' --timeout 120000
```

Must use search results (contain `xsec_token`) before reading notes.

### 雪球

```bash
opencli xueqiu search "query" -f yaml
opencli xueqiu user USER_ID --limit 20
```

### 播客 (小宇宙)

```bash
~/.agent-reach/tools/xiaoyuzhou/transcribe.sh --polish "https://www.xiaoyuzhoufm.com/episode/EPISODE_ID"
```

### LinkedIn

```bash
opencli linkedin search "query" -f yaml
opencli linkedin profile USER_ID
```

Prefer public profiles; avoid login-walled company pages unless using authenticated OpenCLI.

### V2EX (Public API)

```bash
curl -s "https://www.v2ex.com/api/topics/hot.json" -H "User-Agent: agent-reach/1.0"
curl -s "https://www.v2ex.com/api/topics/show.json?node_name=rust&page=1" -H "User-Agent: agent-reach/1.0"
```

### Reddit

```bash
opencli reddit search "query" -f yaml
rdt search "query" --limit 10
```

### Facebook / Instagram

```bash
opencli facebook search "query" -f yaml
opencli instagram user nasa --limit 12 -f yaml
```

### RSS Feeds

```bash
python3 -c "import feedparser; [print(f'{e.title} — {e.link}') for e in feedparser.parse('FEED_URL').entries[:5]]"
```

## Research Report Template

```markdown
## Research: <topic>

### Sources Consulted
- Web search (Exa): N results
- GitHub: N repos
- Cache: `/tmp/zk-research-<topic>.md`

### Key Findings
- <finding 1>
- <finding 2>

### Technical Details (for YOU OS integration)
- <relevant specs, code patterns, architectural decisions>

### References
- [Title](URL)
- [Title](URL)
```

## Enhanced Error Recovery

| Symptom | Auto-Repair | Manual Fallback |
|---------|-------------|-----------------|
| `command not found` | Print install command from `doctor --json` | `pipx install <tool>` or `brew install <tool>` |
| auth failure | Re-run browser login, retry command | Extract cookies if needed; avoid token leakage |
| `429` rate limit | Wait 3s, back off exponentially | Reduce parallel tasks, batch sequential |
| `412 blocked` | Switch backend (Bilibili: use `bili-cli`) | Use mcp/opencli fallback |
| Twitter `404/search fails` | Retry → upgrade tool → OpenCLI fallback | `opencli twitter search "..." -f yaml` |
| MCP timeout | Retry with `--timeout 120000` | Switch to curl/gh alternative |
| Cache not found | Skip lookup, research directly | Re-run pipeline, then cache result |

### Auto-Repair Sequences

**Tool missing:**
```bash
agent-reach doctor --json
# follow doctor install hint, then re-check
```

**Auth failure:**
```bash
# Log in via the platform's browser flow, then rerun the same command.
# If the CLI stores cookies in a known path, confirm permissions without printing secrets.
```

**Rate limit:**
```bash
sleep 3
# rerun single request; reduce parallelism for follow-ups
```

## Maintenance

```bash
agent-reach check-update
```

If a new version is available, inform the user.

## Related Skills

- `zk-fix` — kernel bugfix (research first for unknown components)
- `zk-plan` — planning (research as prerequisite)
- `you-os-kernel-accelerator` — master kernel workflow
