# Cloud models

**Cloud Models** in the left menu is the place for models that run on a subscription. They cost nothing extra, but count toward the limits of your plan.

- **ChatGPT** (Plus or Pro): click **Sign in**. The browser opens, and Zed stores the sign-in in the keychain of this PC.
- **Claude**: works through the Claude agent, for chats and tasks. Anthropic does not allow its subscription in other agents, so the Coordinator itself can not run on it.
- **GitHub Copilot**: sign in with GitHub.

## Which models show in the menus

Click **Choose Models** and tick what you use. These models show up in **New thread**, in the plus menu of the agent panel, for the Coordinator, and at the top of the model list in a chat. A new sign-in starts with one model, the default of that provider. The other models stay in the full model list in a chat.

The choice is the list `agent.favorite_models` in the settings, the same one as the stars in the model list.

## Good to know

- Sign in on each PC. Sign-ins are not in the settings sync.
- What is left of the week only shows while ChatGPT runs in Zed.
- Models with an API key are in Settings, LLM Providers, as before.

## In the code

`crates/left_menu/src/cloud_models_page.rs` is the page, `crates/agent_ui/src/cloud_models.rs` knows which models are chosen.
