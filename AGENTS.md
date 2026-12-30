# AGENTS.md

## Reporting commits and pushes

Always tell the user explicitly whenever you commit and/or push changes (include the commit hash
and whether the push succeeded).

## Web research (project-specific)

For this project, the local Magnitude fallback in the global web-research rule is
**DeepSeek V4.1 Flash 1214 Uncensored GSQ RCO** instead of DeepSeek V4 All Devices.
Use FreeLLMAPI Auto first; if that fails or gives poor results because of the model,
retry the search with this local model:

```bash
opencode run --archived --format json --auto \
  --model 'magnitude/hf:AtomicChat/DeepSeek-V4.1-Flash-1214-Uncensored-GSQ-RCO-GGUF/DeepSeek-V4.1-Flash-1214-GSQ-RCO-IQ2_XXS-00001-of-00007.gguf' \
  "<search question>"
```

Delete every throwaway background session after use, whether it succeeded or failed, using
`opencode session delete <sessionID>` from the JSON output.
