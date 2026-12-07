# Through a gateway

A gateway that serves GPT through the Responses API and Claude through the Messages API with one key (for example
[LiteLLM](https://docs.litellm.ai/), or a company's own model gateway) is set once in `~/.rohand/config.json`:

```json
{"gateway": {"api_base": "http://127.0.0.1:4000/v1", "api_key_env": "GATEWAY_API_KEY"},
 "model": "gw-gpt-6-astra", "reasoning_effort": "high"}
```

Save the key with `rohand login --key-env GATEWAY_API_KEY` (or set the variable). The model's name then picks the
API: a name containing `claude-` goes to the Messages API at the base without `/v1` (or `gateway.anthropic_api_base`),
a name containing `gemini-` to Chat Completions at the base (some gateways serve Gemini only there), anything else to
Responses. `rohand -m gw-claude-opus-5-5` starts a session on Claude; `rohand models` lists what the gateway serves.

Switching between them in a running session with `/model` converts `transcript.json` to the other format and tells
the model. Earlier reasoning is left out, because it only verifies for the model that wrote it.

A gateway prefix such as `gw-` is ignored when looking up built-in prices and context windows, and so is the effort
level at the end of a [known model's](usage.md#known-models) name: `gw-gpt-5.6-sol-low` is priced as `gpt-5.6-sol`
and asked for low effort. `--provider` or `--api-base` on the command line goes around the gateway for that session.

## Pinning an account

`"accounts": {"gw-": "team-a"}` in `gateway` sends every `gw-` model to that one account behind the gateway, using
LiteLLM's deployment names: `gw-gpt-6-astra` goes out as `gw/gpt-6-astra@team-a`. This keeps the prompt cache on one
account instead of a random one per request. The session still shows and prices the model under its own name; other
models are not affected.
