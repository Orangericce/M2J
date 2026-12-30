# AGENTS.md

## Web research

When a task needs a web search, do not switch this session's model and do not use the main
conversation for it. Run a throwaway background OpenCode session with the local Magnitude
model **DeepSeek V4 All Devices**:

```bash
opencode run --archived --format json --auto \
  --model 'magnitude/hf:pengsonal/DeepSeek-V4-All-Devices-GGUF/DeepSeek-V4-Pro-Qwen3.5-9B-UNCENSORED-heretic.Q8_0.gguf' \
  "<search question>"
```

Use that model for the searching only. After the run finishes (success or failure), delete
that specific session with the `sessionID` from the output:

```bash
opencode session delete <sessionID>
```

Do not leave throwaway search sessions behind.

If the search fails with `OpenCode Web Search requires payment (HTTP 402)`, stop and tell
the user; the OpenCode websearch provider has no credits, and it is not a model problem.
