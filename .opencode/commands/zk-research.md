---
Research: Internet research, datasheet, docs
---

Use skill `zk-research`.

You are researching using agent-reach for YOU OS / ZiqaKernel.

Task / research topic:
$ARGUMENTS

Mandatory workflow:

1. Run `agent-reach doctor --json` first to check available backends.

2. Determine which platforms fit the research:
   - Web search (Exa AI) → mcporter call 'exa.web_search_exa(...)'
   - Web reading (Jina) → curl -s "https://r.jina.ai/URL"
   - GitHub repos/code → gh search repos/code
   - YouTube subtitles → yt-dlp --write-sub
   - Bilibili video → bili search/video
   - Twitter/X → twitter search/feed/user-posts
   - V2EX → curl v2ex.com/api
   - RSS → python3 feedparser
   - Podcast transcription → xiaoyuzhou transcribe.sh

3. For comprehensive research, run platforms in parallel (use task subagents).

4. Consolidate findings into a structured report:
   - Sources consulted
   - Key findings per platform
   - Technical relevance to YOU OS
   - References (URLs)

5. After completion run: `agent-reach check-update`
