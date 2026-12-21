# Slice 4f-2 brief — the agent loop, recovery, and runtime guards

Hand this file to the session as its task. It is an implementation brief: **the source it needs is
pasted below**, extracted from the current reference app by function definition. The reference
working tree has uncommitted edits, so the old numeric anchors in `SLICE-4f-BRIEF.md` are not
authoritative. Do not read `agent.py` again in the implementation session; use the pasted source.

**Every path in this brief is relative to `D:\Entity_In_The_Shed`.** Start terminal commands with
`cd /d D:\Entity_In_The_Shed && ` and pass absolute paths to file tools.

- Reference app: `D:\Entity-In-The-Shed` (hyphen); clone: `D:\Entity_In_The_Shed` (underscore).
- Scoping brief: `TODO/SLICE-4f-BRIEF.md`; plan: `TODO/PLAN-Rust-Clone.md` §8.2.
- Branch `main`. The reference has uncommitted edits; do not modify or commit them.
- Citron is the configured engine at `http://127.0.0.1:8080`; its OpenAI-compatible
  `/v1/models` and `/v1/chat/completions` API is already used by `shed-llm`.

## Mission

Port the agent loop, reply recovery, persistence handoff, and the three runtime guards into
`shed-chat`. This is 4f-2, after the committed pure reply layer in 4f-1 and before the HTTP
surface in 4f-3. Do not add an HTTP route, start a server, or edit the frozen browser files.

The required source is the current definition of each function below, pasted verbatim in its
original order. The source anchors were verified against the current reference, not copied from
the stale plan numbers.

## Source

### `agent.py:7799-7851` — `persist_exchange_reply`

```python
def persist_exchange_reply(
    conversation_key,
    user_text,
    reply,
    selected_model,
    response_meta,
    active_character,
    timings,
    total_started,
    reply_segments=None,
):
    """Persist a user/assistant exchange, record persist/total timings, and return the reply tuple.

    ``reply_segments`` is the model's several distinct beats when it produced
    them, and one assistant message is appended per beat so the record matches
    the bubbles the user actually saw. Nothing counts rows here -- the idle
    housekeeper counts messages, and every beat is one -- so several assistant
    rows in a row are structurally fine, and a long reply legitimately uses
    more of the exact window. When segments are absent or unusable this falls
    back to a single append.

    The style the turn ran in is written with the row, so a returning client
    continues the conversation in the same voice.

    The profile update starts here too, in the background: it is the one piece
    of bookkeeping that cannot wait for idle, because it is what the next visit
    is greeted by. A thread rather than a call keeps it off the reply's path.
    """
    persist_started = time.perf_counter()
    delivery_style = str((response_meta or {}).get("delivery_style") or "")
    append_conversation_message(
        conversation_key,
        "user",
        user_text,
        character_profile=active_character,
        delivery_style=delivery_style,
    )
    for segment in extract_reply_segments(reply_segments) or [reply]:
        # The record keeps what the reader was shown, not the delivery markup
        # that chose how it was said. Storing the markup would put it back in
        # front of the entity on the next turn, where it reads as prose.
        append_conversation_message(
            conversation_key,
            "assistant",
            normalize_reply_markup(segment, TONE_TTS_SETTINGS),
            character_profile=active_character,
            delivery_style=delivery_style,
        )
    if conversation_key:
        schedule_conversation_profile_update(conversation_key, active_character)
    record_timing(timings, "persist", persist_started)
    record_timing(timings, "total", total_started)
    return reply, selected_model, response_meta
```

### `agent.py:7854-7871` — `build_protected_tool_auth_reply`

```python
def build_protected_tool_auth_reply(forced_mctrader_tool_call, available_tools, mctrader_mcp_tools=None):
    """The sign-in reply for a forced McTrader call with no token, or None.

    Reachable only for a tool the predicate withholds: a read-only tool such as the
    stock screener is in ``available_tools`` and returns None here, so the request
    runs instead of being walled off. Answering before the model is asked keeps the
    instruction to sign in deterministic, as the trade-code prompt does, rather
    than leaving it to a model to relay.
    """
    if not forced_mctrader_tool_call:
        return None
    tool_name = forced_mctrader_tool_call.get("tool")
    if tool_name in available_tools:
        return None
    tool_definition = get_mctrader_tool_definition(tool_name, mctrader_mcp_tools)
    if tool_definition is None or not mcp_tool_requires_auth(tool_definition):
        return None
    return MCTRADER_SIGNIN_REPLY
```

### `agent.py:7874-7887` — `build_forced_web_search_tool_calls`

```python
def build_forced_web_search_tool_calls(tool_calls, force_web_search, user_text):
    """Prepend a forced search_web tool call when web search is required and not already present."""
    if force_web_search and not any((item or {}).get("tool") == "search_web" for item in tool_calls if isinstance(item, dict)):
        return [
            {
                "tool": "search_web",
                "args": {
                    "query": build_web_search_query(user_text),
                    "max_results": 5,
                },
            },
            *tool_calls,
        ]
    return tool_calls
```

### `agent.py:7890-7946` — `execute_mctrader_tool_calls`

```python
def execute_mctrader_tool_calls(tool_calls, available_tools, mctrader_mcp_tools):
    """Run each requested tool call, capturing per-call results or errors."""
    tool_results = []
    # The credential this app injects, which the model never supplied and which
    # therefore has to be named separately when a trace line is redacted.
    injected_secrets = [mcp_token_var.get() or get_cached_ip_token()]

    for tool_call in tool_calls:
        tool_name = tool_call.get("tool")
        args = tool_call.get("args") or {}
        tool_fn = available_tools.get(tool_name)

        if not tool_fn:
            # Withheld because it needs a sign-in, or simply not a tool at all.
            tool_definition = get_mctrader_tool_definition(tool_name, mctrader_mcp_tools)
            error_text = (
                MCTRADER_AUTH_REQUIRED_TOOL_ERROR
                if tool_definition is not None and mcp_tool_requires_auth(tool_definition)
                else "unknown tool"
            )
            tool_results.append({"tool": tool_name, "error": error_text})
            app.logger.warning(build_mcp_call_trace(tool_name, args, error_text, injected_secrets))
            continue

        tool_definition = get_mctrader_tool_definition(tool_name, mctrader_mcp_tools)
        missing_arguments = find_missing_required_mcp_arguments(tool_definition, args)
        if missing_arguments:
            tool_results.append(
                {"tool": tool_name, "error": build_missing_mcp_arguments_error(tool_name, missing_arguments)}
            )
            app.logger.warning(
                build_mcp_call_trace(
                    tool_name, args, f"refused, missing {', '.join(missing_arguments)}", injected_secrets
                )
            )
            continue

        try:
            result = tool_fn(args)
            # A tool McTrader protects at the API answers with a 401 in its body
            # rather than by failing, so it is reported the way a withheld tool
            # is: the user is sent to the Password (opt) box instead of being
            # shown a status code. Checked here rather than in the wrapper so
            # every MCP call takes one road to the model.
            credential_refusal = (
                MCTRADER_AUTH_REQUIRED_TOOL_ERROR if mcp_result_reports_missing_credentials(result) else ""
            )
            if credential_refusal:
                tool_results.append({"tool": tool_name, "error": credential_refusal})
                app.logger.warning(build_mcp_call_trace(tool_name, args, credential_refusal, injected_secrets))
            else:
                tool_results.append({"tool": tool_name, "result": result})
                app.logger.info(build_mcp_call_trace(tool_name, args, "ok", injected_secrets))
        except Exception as exc:
            tool_results.append({"tool": tool_name, "error": str(exc)})
            app.logger.warning(build_mcp_call_trace(tool_name, args, f"error: {exc}", injected_secrets))
    return tool_results
```

### `agent.py:7949-7971` — `recover_agent_reply`

```python
def recover_agent_reply(messages, reply_text, user_text, selected_model, active_character, temperature, response_details, timings, prompt_cache=None):
    """Run reply recovery, completion, and persona passes, recording their timings."""
    usable_started = time.perf_counter()
    usable_reply = ensure_usable_reply(
        messages,
        reply_text,
        model_name=selected_model,
        temperature=temperature,
        prompt_cache=prompt_cache,
    )
    record_timing(timings, "reply_recovery", usable_started)

    complete_started = time.perf_counter()
    final_reply = ensure_complete_reply(
        messages,
        usable_reply,
        model_name=selected_model,
        response_details=response_details,
        temperature=temperature,
        prompt_cache=prompt_cache,
    )
    record_timing(timings, "reply_completion", complete_started)
    return enforce_persona_reply(user_text, final_reply, active_character)
```

### `agent.py:7974-7995` — `build_agent_follow_up_messages`

```python
def build_agent_follow_up_messages(messages, agent_response, tool_results, force_web_search):
    """Build the follow-up prompt containing serialized tool execution results."""
    return messages + [
        {"role": "assistant", "content": json.dumps(agent_response)},
        {
            "role": "user",
            "content": (
                "Tool execution results:\n"
                f"{json.dumps(tool_results)}\n\n"
                + (
                    "The user asked for current or latest news. Use the search results directly, summarize the best matching result, and name the source. "
                    "Do not invent a headline and do not tell the user to go check a news provider when the results already contain one. "
                    "Do not quote the headline word for word unless asked. Paraphrase it in Greg's voice and add a brief in-character interpretation or opinion while keeping the underlying facts accurate. "
                    if force_web_search
                    else ""
                )
                + "Write the final reply as JSON using the same schema, with an empty tool_calls list. "
                "The preface sentence you already wrote has been spoken to the user; do not repeat it. "
                "Start the new reply with the information the user does not have yet."
            ),
        },
    ]
```

### `agent.py:7998-8329` — `run_agent`

```python
def run_agent(
    user_text,
    conversation_key=None,
    response_mode="spooky",
    model_name=None,
    character_profile=None,
    preferred_language="",
    voice_mode=False,
    client_id="",
):
    timings = {}
    total_started = time.perf_counter()

    setup_started = time.perf_counter()
    selected_model = normalize_AI_MODEL_name(model_name or resolve_AI_MODEL(), default=AI_MODEL)
    active_character = character_profile or build_character_profile()

    # One reading of the drives, taken here because it is an input to both the
    # prompt below and the sampler setting. Taken before the turn rather than
    # after it on purpose: the register of a reply should describe how the entity
    # was when it answered, not how it felt once the answer was out.
    mind_state = refresh_mind_state(active_mind_slug(), time.time())

    model_temperature = resolve_state_temperature(
        resolve_model_temperature(response_mode), mind_state, response_mode=response_mode
    )

    mode_prompt = build_mode_prompt(response_mode, active_character, user_text=user_text)
    mctrader_mcp_tools = list_mctrader_mcp_tools()
    tool_descriptions = resolve_tool_descriptions(mctrader_mcp_tools)
    available_tools = resolve_available_tools(
        mctrader_mcp_tools,    )
    response_meta = {
        "web_used": False,
        "web_tools": [],
        "character": public_character_profile(active_character),
        "mctrader_mcp_tools": [tool.get("name") for tool in mctrader_mcp_tools],
        # Carried so persistence can stamp the conversation with the style this
        # turn was actually delivered in.
        "delivery_style": response_mode,
        "timings": timings,
    }
    record_timing(timings, "setup", setup_started)

    # The character card is the same for every user who picks that character, so
    # a Strata engine can hold it under one name and render it from there. The
    # plan also collects the conversation's own block, which
    # get_conversation_history adds below. Without a block store the prompt is
    # built inline exactly as it always was.
    inline_character_prompt = build_character_system_prompt(active_character or {})
    character_prompt = inline_character_prompt
    prompt_cache = plan_prompt_cache(conversation_key)
    if prompt_cache is not None:
        cache_tag = character_prompt_cache_id(active_character)
        if cache_tag:
            character_block = character_block_key(cache_tag)
            prompt_cache.pin = character_block
            character_prompt = prompt_cache.reference(character_block, inline_character_prompt)

    user_model_prompt = build_mind_user_prompt(client_id, user_text)
    mind_prompt = mind_state_prompt_for_turn(active_mind_slug())

    def assemble_messages(cache_plan):
        """The turn's prompt by block name, or with every text inline for no plan."""
        combined_system = build_combined_system_prompt(
            tool_descriptions=tool_descriptions,
            active_character=active_character,
            preferred_language=preferred_language,
            mode_prompt=mode_prompt,
            voice_mode=voice_mode,
            user_model_prompt=user_model_prompt,
            mind_state_prompt=mind_prompt,
            character_prompt=character_prompt if cache_plan is not None else inline_character_prompt,
        )
        assembled = [{"role": "system", "content": combined_system}]
        assembled.extend(
            get_conversation_history(
                conversation_key,
                character_profile=active_character,
                prompt_cache=cache_plan,
            )
        )
        return assembled

    history_started = time.perf_counter()
    messages = assemble_messages(prompt_cache)
    if prompt_cache is not None and not store_prompt_cache_blocks(prompt_cache):
        app.logger.warning(
            "prompt cache: the engine would not hold this turn's blocks; sending the prompt inline"
        )
        prompt_cache = None
        messages = assemble_messages(None)
    record_timing(timings, "history", history_started)

    current_user_message = user_text

    def finish(*args, **kwargs):
        """Record the turn against the user model, then persist the exchange.

        Wrapping the return rather than editing each of the five
        ``persist_exchange_reply`` calls below, because there are five of them
        and a sixth would silently not be observed. Every path out of this
        function is a turn the user actually had, so every path is observed
        exactly once. The observation cannot raise, so it cannot cost a reply.
        """
        observe_mind_user_turn(
            client_id,
            current_user_message,
            delivery_style=response_mode,
            character_slug=str((active_character or {}).get("slug") or ""),
        )
        # A reply is the only progress a goal can make, so the same funnel that
        # records the turn records that too. It cannot raise, for the same
        # reason: bookkeeping must never cost the user their answer.
        observe_goal_progress(time.time())
        return persist_exchange_reply(*args, **kwargs)

    recall_started = time.perf_counter()
    recalled_reply = try_answer_conversation_recall_question(
        current_user_message,
        conversation_key,
        character_profile=active_character,
    )
    record_timing(timings, "recall", recall_started)
    if recalled_reply:
        return finish(
            conversation_key,
            current_user_message,
            recalled_reply,
            selected_model,
            response_meta,
            active_character,
            timings,
            total_started,
        )

    effective_user_message = resolve_followup_action_request(current_user_message, messages)
    effective_user_message = resolve_contextual_mctrader_request(
        effective_user_message,
        messages,
        mctrader_mcp_tools=mctrader_mcp_tools,
    )
    messages.append({"role": "user", "content": current_user_message})
    force_web_search = should_force_web_search(effective_user_message)
    forced_mctrader_tool_call = infer_mctrader_tool_call(
        effective_user_message,
        mctrader_mcp_tools=mctrader_mcp_tools,
    )
    missing_broker_id_reply = build_missing_broker_id_reply(
        effective_user_message,
        forced_mctrader_tool_call,
        mctrader_mcp_tools=mctrader_mcp_tools,
    )
    if missing_broker_id_reply:
        return finish(
            conversation_key,
            current_user_message,
            missing_broker_id_reply,
            selected_model,
            response_meta,
            active_character,
            timings,
            total_started,
        )

    auth_reply = build_protected_tool_auth_reply(
        forced_mctrader_tool_call,
        available_tools,
        mctrader_mcp_tools=mctrader_mcp_tools,
    )
    if auth_reply:
        return finish(
            conversation_key,
            current_user_message,
            auth_reply,
            selected_model,
            response_meta,
            active_character,
            timings,
            total_started,
        )

    # A preview the user has not answered yet is a trade waiting on one word, and
    # that word is the code they were given rather than the trade again. Resolved
    # before the model is asked, and taken out of the store as it is used, so a
    # "confirm" can send one order and never a second.
    forced_trade_confirmation = resolve_trade_confirmation_call(
        conversation_key,
        current_user_message,
        available_tools,
        time.time(),
    )
    trade_code_reply = build_trade_code_prompt(
        conversation_key,
        current_user_message,
        time.time(),
    )
    if trade_code_reply:
        return finish(
            conversation_key,
            current_user_message,
            trade_code_reply,
            selected_model,
            response_meta,
            active_character,
            timings,
            total_started,
        )

    # Streaming only pays for itself when a browser is polling the job for
    # sentences to speak; without one this is pure overhead on every turn.
    stream_publisher = (
        ReplyStreamPublisher(lambda sentence: append_browser_chat_job_progress(sentence=sentence))
        if chat_job_id_var.get()
        else None
    )
    first_model_started = time.perf_counter()
    agent_response = call_lm_engine(
        messages,
        model_name=selected_model,
        temperature=model_temperature,
        on_delta=stream_publisher.feed if stream_publisher else None,
        **prompt_cache_call_kwargs(prompt_cache),
    )
    record_timing(timings, "lm_engine_initial", first_model_started)
    streamed_prefix = stream_publisher.finish() if stream_publisher else ""
    response_meta["streamed_prefix"] = streamed_prefix
    response_meta["streamed_sentences"] = stream_publisher.published if stream_publisher else 0
    response_meta["stream_aborted"] = bool(stream_publisher and stream_publisher.aborted)
    tool_calls = agent_response.get("tool_calls") or []

    if not isinstance(tool_calls, list):
        raise RuntimeError("Model returned invalid tool_calls")

    if forced_trade_confirmation:
        # "Confirm" answers the preview and nothing else -- the preview is the
        # only thing outstanding. The model's own calls are dropped rather than
        # merged because the call it reaches for here is another preview, and a
        # second preview would issue a second code and leave the first to expire
        # unspent. That loop is the whole reason the code is tracked per
        # conversation in the first place.
        tool_calls = [forced_trade_confirmation]
    else:
        tool_calls = merge_forced_tool_call(tool_calls, forced_mctrader_tool_call)

    tool_calls = build_forced_web_search_tool_calls(tool_calls, force_web_search, current_user_message)

    if not tool_calls:
        initial_reply = str(agent_response.get("reply", "I could not generate a response.")).strip()
        final_reply = recover_agent_reply(
            messages,
            initial_reply,
            current_user_message,
            selected_model,
            active_character,
            model_temperature,
            agent_response,
            timings,
            prompt_cache=prompt_cache,
        )
        # The user may already be hearing the streamed sentences, so hand the
        # browser only what is left rather than the whole reply again.
        remaining, replaced = split_reply_after_stream(final_reply, streamed_prefix)
        response_meta["streamed_remaining"] = remaining
        response_meta["stream_replaced"] = replaced
        reply_segments = resolve_reply_segments(agent_response, initial_reply, final_reply)
        response_meta["reply_segments"] = reply_segments
        return finish(
            conversation_key,
            current_user_message,
            final_reply,
            selected_model,
            response_meta,
            active_character,
            timings,
            total_started,
            reply_segments=reply_segments,
        )

    tools_started = time.perf_counter()
    tool_results = execute_mctrader_tool_calls(tool_calls, available_tools, mctrader_mcp_tools)
    update_pending_trade(conversation_key, tool_results, time.time())
    record_timing(timings, "tools", tools_started)

    successful_web_tools = []
    for item in tool_results:
        tool_name = item.get("tool")
        if tool_name in {"search_web", "fetch_webpage"} and "error" not in item:
            successful_web_tools.append(tool_name)

    response_meta["web_tools"] = sorted(set(successful_web_tools))
    response_meta["web_used"] = bool(response_meta["web_tools"])

    follow_up_messages = build_agent_follow_up_messages(messages, agent_response, tool_results, force_web_search)
    final_model_started = time.perf_counter()
    final_response = call_lm_engine(
        follow_up_messages,
        model_name=selected_model,
        temperature=model_temperature,
        **prompt_cache_call_kwargs(prompt_cache),
    )
    record_timing(timings, "lm_engine_followup", final_model_started)
    final_reply = str(final_response.get("reply", "I ran the requested action.")).strip()
    completed_reply = recover_agent_reply(
        follow_up_messages,
        final_reply,
        current_user_message,
        selected_model,
        active_character,
        model_temperature,
        final_response,
        timings,
        prompt_cache=prompt_cache,
    )
    # The preface was spoken before the tool ran. The follow-up prompt asks the
    # model not to repeat it, but if it does, the duplicate must not be heard
    # twice -- so only the part beyond what was already said is sent.
    response_meta["tools_used"] = True
    response_meta["streamed_remaining"] = strip_streamed_prefix(completed_reply, streamed_prefix)
    reply_segments = resolve_reply_segments(final_response, final_reply, completed_reply)
    response_meta["reply_segments"] = reply_segments
    return finish(
        conversation_key,
        current_user_message,
        completed_reply,
        selected_model,
        response_meta,
        active_character,
        timings,
        total_started,
        reply_segments=reply_segments,
    )
```

### `agent.py:8332-8413` — `ensure_complete_reply`

```python
def ensure_complete_reply(messages, reply_text, model_name=None, response_details=None, temperature=None, prompt_cache=None):
    current_user_text = latest_user_message_text(messages)
    reply_is_incomplete = looks_incomplete(reply_text, response_details=response_details)

    if not reply_is_incomplete and not looks_like_task_stub_reply(current_user_text, reply_text) \
            and not looks_like_action_teaser_reply(reply_text):
        return reply_text

    if looks_like_action_teaser_reply(reply_text) and not reply_is_incomplete:
        # The reply announced work and stopped -- the reported failure was
        # "Let me take a closer look.", which was accepted as the final answer.
        # This needs its own prompt. The continuation prompt below says "continue
        # from exactly where it stopped", which asks the model to finish a
        # half-written sentence; nothing was half-written here, the sentence
        # completed and the work did not, so that instruction invites an
        # invented continuation. Ask for the result instead.
        #
        # One attempt only, and the original reply is kept if the retry is no
        # better, so the worst case remains exactly today's behaviour.
        teaser_response = call_lm_engine(
            messages + [
                {"role": "assistant", "content": json.dumps({"reply": reply_text, "tool_calls": []})},
                {
                    "role": "user",
                    "content": (
                        "Your previous reply announced an action instead of reporting its result, and the user is left waiting. "
                        "Give the result now as a complete answer. Do not announce further actions and do not ask the user to wait. "
                        "Return JSON using the same schema with an empty tool_calls list."
                    ),
                },
            ],
            model_name=model_name,
            num_predict=lm_engine_COMPLETION_NUM_PREDICT,
            temperature=temperature,
            **prompt_cache_call_kwargs(prompt_cache),
        )
        recovered_reply = str(teaser_response.get("reply", "")).strip()
        if not looks_unusable_reply(recovered_reply) and not looks_like_action_teaser_reply(recovered_reply):
            return recovered_reply
        return reply_text

    # Not a teaser, or a teaser that was also cut off mid-sentence -- in the
    # latter case the reply really was truncated and continuation is right.
    completion_messages = messages + [
        {"role": "assistant", "content": json.dumps({"reply": reply_text, "tool_calls": []})},
        {
            "role": "user",
            "content": (
                "Your previous reply was cut off. Continue from exactly where it stopped without restarting from the beginning. "
                "If you can continue cleanly, return only the missing continuation text. If continuation is impossible, return the complete corrected reply instead. "
                "Return JSON using the same schema with an empty tool_calls list."
            ),
        },
    ]

    completed_reply = str(reply_text or "").strip()
    completion_response = response_details

    for _ in range(2):
        completion_response = call_lm_engine(
            completion_messages,
            model_name=model_name,
            num_predict=lm_engine_COMPLETION_NUM_PREDICT,
            temperature=temperature,
            **prompt_cache_call_kwargs(prompt_cache),
        )
        completion_text = str(completion_response.get("reply", "")).strip()
        completed_reply = merge_completed_reply(reply_text, completion_text)
        if not looks_incomplete(completed_reply, response_details=completion_response):
            return completed_reply
        completion_messages = messages + [
            {"role": "assistant", "content": json.dumps({"reply": completed_reply, "tool_calls": []})},
            {
                "role": "user",
                "content": (
                    "The continuation was still cut off. Continue again from the exact final words already written. "
                    "Do not restart the previous response. Return only the missing continuation text as JSON with empty tool_calls."
                ),
            },
        ]

    return completed_reply or reply_text
```

### `agent.py:8416-8450` — `ensure_usable_reply`

```python
def ensure_usable_reply(messages, reply_text, model_name=None, temperature=None, prompt_cache=None):
    latest_user_text = ""
    for message in reversed(messages or []):
        if message.get("role") == "user":
            latest_user_text = str(message.get("content", "")).strip()
            break

    if (
        not looks_unusable_reply(reply_text)
        and not looks_out_of_character_reply(reply_text)
        and not looks_unprompted_identity_reply(latest_user_text, reply_text)
        and not looks_like_recovery_meta_reply(reply_text)
        and not looks_like_generic_handoff_reply(latest_user_text, reply_text)
    ):
        return reply_text

    retry_messages = messages + [
        {"role": "assistant", "content": json.dumps({"reply": reply_text, "tool_calls": []})},
        {
            "role": "user",
            "content": (
                "Your previous reply did not answer the user correctly or broke character. Answer the user's request directly now. "
                "Keep the current mode and persona instructions. Return JSON using the same schema with an empty tool_calls list."
            ),
        },
    ]

    retry_response = call_lm_engine(
        retry_messages,
        model_name=model_name,
        temperature=temperature,
        **prompt_cache_call_kwargs(prompt_cache),
    )
    retried_reply = str(retry_response.get("reply", reply_text)).strip()
    return retried_reply or reply_text
```

### `agent.py:8453-8454` — `is_duplicate_event`

```python
def is_duplicate_event(event_id):
    return _is_duplicate_event(event_id, RECENT_EVENT_LOCK, RECENT_EVENT_IDS)
```

## Tests

Port all **147** tests in `tests/test_reply_recovery.py`. The current test definitions are:

- `test_a_bare_python_dict_in_prose_is_not_read_as_a_reply_document` (reference line 277)
- `test_a_complete_reply_costs_no_call` (reference line 2153)
- `test_a_lone_replies_entry_fills_a_missing_reply` (reference line 2237)
- `test_a_read_intent_never_forces_the_seed_tool` (reference line 1680)
- `test_a_second_teaser_falls_back_to_the_original` (reference line 2129)
- `test_a_single_beat_is_not_a_segment_list` (reference line 2208)
- `test_a_truncated_reply_still_uses_the_continuation_prompt` (reference line 2164)
- `test_a_truncated_teaser_uses_the_continuation_prompt` (reference line 2176)
- `test_active_delivery_templates_live_in_prompts_folder` (reference line 685)
- `test_an_explicit_reply_beats_a_lone_replies_entry` (reference line 2227)
- `test_an_unusable_recovery_falls_back_to_the_original` (reference line 2143)
- `test_answer_direct_character_origin_question_requires_real_origin_prompt` (reference line 1205)
- `test_available_tools_and_descriptions_agree_on_a_signed_out_session` (reference line 1646)
- `test_available_tools_and_descriptions_agree_once_signed_in` (reference line 1667)
- `test_blank_entries_do_not_create_a_segment_list` (reference line 2247)
- `test_build_character_profile_exposes_extended_template_fields` (reference line 955)
- `test_build_character_profile_prefers_voice_gender_when_not_curated` (reference line 1006)
- `test_build_mode_prompt_replaces_character_variables` (reference line 187)
- `test_build_mode_prompt_uses_selected_delivery_style_template` (reference line 220)
- `test_call_lm_engine_surfaces_clear_message_for_401` (reference line 161)
- `test_character_facts_uses_explicit_fields_authoritatively` (reference line 1170)
- `test_choose_reply_laugh_path_returns_a_file_when_laughs_exist` (reference line 661)
- `test_classify_character_question_does_not_treat_read_aloud_text_as_origin` (reference line 1200)
- `test_classify_character_question_requires_explicit_three_word_plus_prompt` (reference line 1195)
- `test_classify_character_question_uses_topics_instead_of_exact_question_strings` (reference line 1191)
- `test_enforce_persona_reply_repairs_name_question` (reference line 751)
- `test_enforce_persona_reply_strips_identity_lead_for_unrelated_request` (reference line 760)
- `test_ensure_complete_reply_retries_long_multiline_reply_cut_off_mid_phrase` (reference line 517)
- `test_ensure_complete_reply_retries_task_stub_reply` (reference line 567)
- `test_ensure_complete_reply_retries_when_lm_engine_reports_length_stop` (reference line 549)
- `test_ensure_complete_reply_stitches_continuation_and_uses_completion_budget` (reference line 593)
- `test_ensure_usable_reply_does_not_retry_usable_reply` (reference line 816)
- `test_ensure_usable_reply_retries_recovery_meta_reply` (reference line 799)
- `test_ensure_usable_reply_retries_unprompted_identity_reply` (reference line 786)
- `test_ensure_usable_reply_retries_unusable_reply` (reference line 769)
- `test_fetch_AI_MODEL_names_skips_cloud_backed_models` (reference line 157)
- `test_fetch_AI_MODEL_names_uses_lm_engine_tags_response` (reference line 153)
- `test_get_conversation_history_carries_only_the_exact_window` (reference line 823)
- `test_get_conversation_history_carries_the_profile_and_greets_a_return` (reference line 841)
- `test_get_conversation_history_does_not_greet_a_person_mid_conversation` (reference line 877)
- `test_get_conversation_history_returns_summary_memory_and_recent_messages` (reference line 925)
- `test_get_delivery_tts_settings_uses_hard_coded_style_defaults` (reference line 621)
- `test_get_reply_laugh_dir_uses_workspace_laugh_folder` (reference line 675)
- `test_getenv_first_falls_back_to_legacy_shakespearean_name` (reference line 90)
- `test_getenv_first_prefers_shakespear_alias` (reference line 76)
- `test_infer_mctrader_tool_call_accepts_matt_trader_positions_request` (reference line 1260)
- `test_infer_mctrader_tool_call_accepts_spelled_out_broker_number` (reference line 1274)
- `test_infer_mctrader_tool_call_extracts_analysis_optional_args` (reference line 1321)
- `test_infer_mctrader_tool_call_extracts_positions_request_and_broker` (reference line 1246)
- `test_infer_mctrader_tool_call_extracts_screener_exchange_codes` (reference line 1417)
- `test_infer_mctrader_tool_call_maps_broker_id_to_camel_case_schema_argument` (reference line 1288)
- `test_infer_mctrader_tool_call_routes_bigmovers_seed_requests` (reference line 1448)
- `test_infer_mctrader_tool_call_routes_stock_screener_requests` (reference line 1388)
- `test_infer_mctrader_tool_call_routes_unrealised_profit_requests_to_positions_tool` (reference line 1302)
- `test_infer_mctrader_tool_call_uses_default_exchange_for_analysis` (reference line 1354)
- `test_list_available_voices_keeps_full_catalog_and_prioritizes_language_match` (reference line 1848)
- `test_list_reply_laugh_paths_accepts_suffixed_filenames` (reference line 648)
- `test_looks_incomplete_rejects_lm_engine_length_stop_even_with_terminal_punctuation` (reference line 481)
- `test_looks_incomplete_rejects_long_multiline_reply_cut_off_mid_phrase` (reference line 498)
- `test_looks_like_generic_handoff_reply_rejects_how_may_i_assist_for_substantive_request` (reference line 726)
- `test_looks_like_recovery_meta_reply_accepts_empty_object_excuse` (reference line 713)
- `test_looks_like_task_stub_reply_accepts_actual_short_poem` (reference line 514)
- `test_looks_like_task_stub_reply_rejects_short_acknowledgement_for_poem_request` (reference line 511)
- `test_looks_out_of_character_reply_accepts_ai_disclaimer_variants` (reference line 708)
- `test_looks_unprompted_identity_reply_rejects_name_blurt_for_unrelated_request` (reference line 747)
- `test_looks_unusable_reply_accepts_known_variants` (reference line 691)
- `test_looks_unusable_reply_rejects_normal_reply` (reference line 705)
- `test_merge_completed_reply_appends_continuation_without_restarting` (reference line 585)
- `test_no_eodhd_router_forces_a_local_tool` (reference line 2434)
- `test_no_eodhd_tool_is_implemented_here` (reference line 2429)
- `test_no_replies_key_is_unchanged_behaviour` (reference line 2219)
- `test_no_source_file_calls_the_eodhd_api` (reference line 2448)
- `test_normalize_AI_MODEL_name_strips_invalid_double_latest_suffix` (reference line 57)
- `test_normalize_browser_delivery_style_accepts_canonical_values_only` (reference line 110)
- `test_normalize_browser_delivery_style_falls_back_for_invalid_values` (reference line 116)
- `test_normalize_browser_model_name_accepts_only_allowlisted_models` (reference line 169)
- `test_normalize_browser_text_preserves_line_breaks` (reference line 173)
- `test_normalize_reply_text_preserves_urls_and_emails` (reference line 491)
- `test_normalize_reply_text_restores_prose_spacing_after_punctuation` (reference line 486)
- `test_parse_model_json_content_accepts_the_array_form_inside_an_envelope` (reference line 343)
- `test_parse_model_json_content_does_not_read_a_tone_tag_as_an_envelope` (reference line 325)
- `test_parse_model_json_content_drops_a_segment_that_was_only_an_envelope` (reference line 454)
- `test_parse_model_json_content_ignores_an_envelope_written_in_speech_markers` (reference line 388)
- `test_parse_model_json_content_keeps_a_structured_tool_call_over_a_prose_one` (reference line 468)
- `test_parse_model_json_content_keeps_a_tone_tag_beside_an_empty_envelope` (reference line 337)
- `test_parse_model_json_content_keeps_the_prose_around_a_salvaged_envelope` (reference line 312)
- `test_parse_model_json_content_leaves_a_reply_without_an_envelope_alone` (reference line 402)
- `test_parse_model_json_content_normalizes_args_that_are_not_an_object` (reference line 381)
- `test_parse_model_json_content_reads_a_python_dict_repr` (reference line 254)
- `test_parse_model_json_content_reads_python_literals_inside_a_repr` (reference line 269)
- `test_parse_model_json_content_returns_plain_text_reply` (reference line 246)
- `test_parse_model_json_content_salvages_a_prose_tool_call_envelope` (reference line 296)
- `test_parse_model_json_content_salvages_an_envelope_in_every_segment` (reference line 432)
- `test_parse_model_json_content_salvages_an_envelope_inside_a_structured_reply` (reference line 418)
- `test_parse_model_json_content_salvages_truncated_reply_string` (reference line 288)
- `test_parse_model_json_content_still_reads_json_first` (reference line 283)
- `test_parse_model_json_content_strips_an_envelope_it_cannot_read` (reference line 353)
- `test_parse_prompt_markdown_splits_frontmatter_and_body` (reference line 178)
- `test_parse_surfaces_segments_and_keeps_reply_as_the_join` (reference line 2200)
- `test_persist_appends_one_assistant_message_per_segment_in_order` (reference line 2283)
- `test_persist_asks_for_the_profile_to_be_saved_when_the_turn_ends` (reference line 2396)
- `test_persist_never_drops_the_reply_when_segments_are_unusable` (reference line 2373)
- `test_persist_stamps_every_row_with_the_style_the_turn_ran_in` (reference line 2352)
- `test_persist_stores_the_words_without_the_delivery_markup` (reference line 2328)
- `test_persist_without_segments_appends_a_single_message` (reference line 2308)
- `test_prompt_allows_laugh_uses_frontmatter` (reference line 611)
- `test_render_prompt_variables_keeps_legacy_double_braces_working` (reference line 242)
- `test_resolve_AI_MODEL_returns_normal_model_regardless_of_mode` (reference line 68)
- `test_resolve_available_tools_wraps_mcp_tool_calls` (reference line 1628)
- `test_resolve_contextual_mctrader_request_reuses_recent_trader_context_for_balances` (reference line 1483)
- `test_resolve_contextual_mctrader_request_reuses_recent_trader_context_for_screener_followup` (reference line 1501)
- `test_resolve_drops_segments_when_recovery_rewrote_the_reply` (reference line 2272)
- `test_resolve_followup_action_request_reuses_prior_mctrader_request_for_continue` (reference line 1617)
- `test_resolve_model_temperature_is_case_insensitive_and_defaults_to_normal` (reference line 132)
- `test_resolve_model_temperature_routes_each_style_to_its_own_knob` (reference line 121)
- `test_resolve_reports_segments_when_the_reply_is_unchanged` (reference line 2267)
- `test_resolve_tolerates_a_response_without_segments` (reference line 2279)
- `test_retention_removes_a_leftover_conversation_backup` (reference line 911)
- `test_run_agent_asks_for_broker_id_when_account_tool_accepts_it_and_none_is_supplied` (reference line 1575)
- `test_run_agent_continue_retries_prior_mctrader_request_after_teaser_reply` (reference line 1911)
- `test_run_agent_forces_account_snapshot_for_balance_followup` (reference line 1519)
- `test_run_agent_forces_positions_snapshot_for_matt_trader_request` (reference line 2017)
- `test_run_agent_forces_positions_snapshot_when_model_returns_teaser_only` (reference line 1862)
- `test_run_agent_gates_mutating_screener_seed_without_token` (reference line 1794)
- `test_run_agent_retries_meta_handoff_after_positions_tool_result` (reference line 1967)
- `test_run_agent_runs_read_only_broker_tool_without_token` (reference line 1731)
- `test_run_agent_short_circuits_recall_questions_without_model_call` (reference line 1220)
- `test_save_and_load_conversation_record_round_trip` (reference line 892)
- `test_screener_request_and_seed_request_pick_their_own_tools` (reference line 1707)
- `test_segments_are_capped` (reference line 2255)
- `test_shakespearean_prompt_template_is_standalone` (reference line 104)
- `test_should_include_reply_laugh_uses_frontmatter_and_50_50_chance` (reference line 626)
- `test_sort_browser_model_options_orders_smallest_first` (reference line 149)
- `test_spooky_temperature_stays_out_of_the_padding_range` (reference line 140)
- `test_teaser_recovery_asks_for_the_result_not_a_continuation` (reference line 2101)
- `test_teaser_recovery_is_attempted_exactly_once` (reference line 2115)
- `test_the_keyring_status_reports_no_market_data_credential` (reference line 2444)
- `test_the_reported_failure_is_recovered` (reference line 2086)
- `test_there_is_no_eodhd_client_module` (reference line 2440)
- `test_try_answer_conversation_recall_question_answers_direct_character_name` (reference line 1125)
- `test_try_answer_conversation_recall_question_answers_direct_origin_question` (reference line 1138)
- `test_try_answer_conversation_recall_question_answers_previous_question_prompt` (reference line 1081)
- `test_try_answer_conversation_recall_question_answers_prior_ask_check` (reference line 1099)
- `test_try_answer_conversation_recall_question_answers_specific_origin_question` (reference line 1151)
- `test_try_answer_conversation_recall_question_reports_insufficient_history` (reference line 1064)
- `test_try_answer_conversation_recall_question_returns_requested_turn` (reference line 1045)
- `test_voice_depth_mapping_uses_72_as_neutral` (reference line 62)

## Required design

- Keep the source order of persistence, tool authorization, recovery, completion, and persona checks.
- `TurnGate` must own the single conversation-turn slot; two concurrent turns must produce one busy reply and one completed turn.
- The chat-job TTL and sentence cap, and the duplicate-event guard, belong to this slice and must have proving tests.
- Use the existing `shed-llm` OpenAI-compatible transport for Citron; do not invent a llama.cpp-only router assumption.
- `shed-chat` may use its planned dependencies but must not depend on `shed-http` or `shed-server`.
- Do not edit `templates/`, `static/`, `styles/`, `characters/`, or `tests/*.js`; they are frozen assets.

## Gate

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm test
```

The Stage-4 exit gate remains for 4f-3: a real chat turn must stream sentences to the frozen client,
and two simultaneous requests must reproduce the busy path.

## Stop condition

If the gate is red after two honest fix attempts, stop and report the output. Do not widen this slice
or merge 4f-3 into it. Commit this brief and the 4f-2 implementation separately only when each is green.
