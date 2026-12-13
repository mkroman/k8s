# chadgpt

Deploys [chadgpt](https://github.com/rwx-labs/chadgpt), an IRC bot that replies
to messages addressed to its nickname using an OpenAI or Anthropic model.

The chart renders the bot's `config.yaml` into a ConfigMap and mounts it into a
single `Deployment`. The `irc` and `llm` values intentionally mirror the
upstream `config.yaml` keys (including its `snake_case` names), so they can be
copied between the chart and the bot documentation. Missing optional keys are
generally omitted from the rendered file, which lets the bot apply its own
defaults; `irc.username` falls back to `irc.nick`, and empty lists render as
empty lists. `values.schema.json` validates the merged values before anything
is rendered.

## Prerequisites

- Kubernetes 1.19 or newer.
- An IRC server reachable from the cluster. TLS is on by default.
- A Secret named `chadgpt-env` containing the provider API key:
  - `ANTHROPIC_API_KEY` when `llm.provider` is `anthropic`
  - `OPENAI_API_KEY` when `llm.provider` is `openai`

The chart does not create this Secret. Create it once per namespace before the
first sync:

```bash
kubectl create namespace chadgpt
kubectl --namespace chadgpt create secret generic chadgpt-env \
  --from-literal=ANTHROPIC_API_KEY='...'
```

To use a different Secret name, replace `envFrom` in a values file:

```yaml
envFrom:
  - secretRef:
      name: my-chadgpt-credentials
```

## Installation

```bash
helm upgrade --install chadgpt ./chadgpt \
  --namespace chadgpt \
  --create-namespace
```

In this repository the Application is managed by Argo CD. The default
deployment uses the base values; `values-gork.yaml` and `values-magistr.yaml`
are extra values files selected by their Applications.

Render without installing:

```bash
helm template chadgpt ./chadgpt --namespace chadgpt
helm template chadgpt ./chadgpt --namespace chadgpt -f chadgpt/values-gork.yaml
```

## Configuration

All keys and their inline documentation live in [`values.yaml`](values.yaml).
The two application sections are described below. Keys that are omitted are
generally left to the bot's defaults; `irc.username` falls back to
`irc.nick`.

### IRC

| Key | Default | Description |
| --- | --- | --- |
| `irc.host` | `irc.rwx.im` | IRC server hostname or IP address. Required. |
| `irc.port` | `6697` | IRC server port. |
| `irc.tls` | `true` | Connect using TLS. |
| `irc.nick` | `claude` | Bot nickname. Required. |
| `irc.username` | empty | Ident/username. Defaults to `irc.nick`. |
| `irc.version` | `github.com/rwx-labs/chadgpt` | Reply to CTCP VERSION requests. |
| `irc.keepnick` | `true` | Reclaim `irc.nick` when it becomes available. |
| `irc.channels` | `["#uplink", "#chad"]` | Channels to join after registering. |
| `irc.ignored_nicks` | `["meta", "chad*", ...]` | Nickname patterns to ignore. `*` is a wildcard. |
| `irc.message_max_length` | `4094` | Maximum line length before the IRC client splits a message. |

### LLM

| Key | Default | Description |
| --- | --- | --- |
| `llm.provider` | `anthropic` | Provider: `anthropic` or `openai`. |
| `llm.model` | `claude-sonnet-5-5` | Model identifier. Required. |
| `llm.base_url` | empty | Override the provider API base URL (for OpenAI-compatible servers, usually ending in `/v1`). |
| `llm.max_completion_tokens` | `12000` | Maximum number of generated tokens. |
| `llm.reasoning_method` | `adaptive` | `think-answer-tags`, `thinking-message`, `adaptive`, `none` or `false`. |
| `llm.reasoning_tokens` | `10000` | Reasoning budget for non-adaptive Anthropic thinking. |
| `llm.reasoning_effort` | `high` | Reasoning effort for models that support it (`minimal`, `low`, `medium`, `high`, `xhigh`). |
| `llm.thoughts_channel` | empty | Channel for thought messages. Empty disables them. |
| `llm.seed` | unset | Seed for deterministic sampling on supported OpenAI models. |
| `llm.messages` | system/user prompt | Message list; `role` and `content` are required and `name` is optional. |

The current bot ignores legacy `temperature`, `top_p`, `presence_penalty`,
`frequency_penalty` and `max_tokens` keys, so the chart does not expose them.
Use `max_completion_tokens` and the `reasoning_*` keys instead.

### Prompt templates

Each `llm.messages[].content` is rendered by the bot with Nunjucks (Jinja 2)
before it is sent to the provider. The available variables are:

| Variable | Description |
| --- | --- |
| `botGecos` | The bot's "real name". |
| `botNick` | The bot's current nickname. |
| `botUsername` | The bot's ident/username. |
| `channel` | Channel the message was sent in. |
| `currentTime` | Current time as a Date object. |
| `currentTimeUtc` | Current time as a UTC string. |
| `message` | Message text without the bot nickname. |
| `model` | Value of `llm.model`. |
| `nick` | Nickname of the sender. |
| `provider` | Value of `llm.provider`. |
| `rawMessage` | Full message including the bot nickname. |

Because the content is rendered by the bot rather than by Helm, `{{ ... }}`
expressions in the messages are preserved in the ConfigMap.

### Workload settings

The chart also exposes the usual image, pull secret, pod annotation, pod and
container security context, resource, node selector, toleration and affinity
values. `env` adds individual environment variables and `envFrom` imports a
Secret or ConfigMap (the default is `chadgpt-env`). See `values.yaml` for the
defaults.

Changing the bot configuration changes the ConfigMap checksum annotation and
rolls the pod. Rotating a key in `envFrom` does not change the pod template, so
restart the Deployment after updating the Secret.

## Operational notes

- The Deployment uses `strategy: Recreate`. Only one instance should hold the
  IRC nickname, and a rolling update could briefly run two connected bots.
- The bot has no HTTP endpoint, so the chart defines no probes. Check the
  structured JSON logs with
  `kubectl --namespace chadgpt logs deployment/chadgpt -f`.
- The container runs as UID 1000 with a read-only root filesystem. The only
  mount is the generated configuration ConfigMap.

## Validation

```bash
helm lint chadgpt
./hack/ci/validate-helm.sh chadgpt
yamllint --no-warnings --config-file hack/ci/yamllint.yaml \
  chadgpt/Chart.yaml chadgpt/values*.yaml
```
