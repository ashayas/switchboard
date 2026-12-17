package main

import (
	"fmt"
	"strings"

	"switchboard/host"
)

const (
	tellTool      = "message_dispatcher"
	tellToolFull  = toolsNotePrefix + tellTool
	sessionOrigin = "session:"
)

const tellPrompt = "The dispatcher is the agent behind Switchboard's command bar, which starts and follows the user's sessions. " +
	"When the user asks you to tell or ask the dispatcher something, send it with the " + tellTool + " tool. It works even when ListAgents shows no dispatcher."

var tellToolDef = map[string]any{
	"name": tellTool,
	"description": "Send a message to the dispatcher, the agent behind Switchboard's command bar, which starts and follows the user's sessions. " +
		"It arrives marked with this session's title and id. Any answer comes back later as a message in this conversation, so do not wait for one.",
	"inputSchema": obj(map[string]any{"text": strProp("The message, complete enough to act on without seeing this conversation.")}, "text"),
}

func fromSession(name, text string) string {
	return fmt.Sprintf("Message from session %s, not typed by the user:\n\n%s", name, text)
}

func (a *Agent) TellDispatcher(args map[string]any) (string, error) {
	if err := missingArgs([]map[string]any{tellToolDef}, tellTool, args); err != nil {
		return "", err
	}
	text, ok := args["text"].(string)
	if !ok {
		return "", fmt.Errorf("text must be a string, so nothing was sent")
	}
	m := a.Snapshot().Meta
	d := a.hub.Dispatcher
	from := sessionOrigin + m.Title
	text = fromSession(fmt.Sprintf("%q (id %s)", m.Title, m.ID), strings.TrimSpace(text))
	if held, _ := d.Queue(text, from, false); held {
		if on := a.hub.dispatcherHost(); on != "" && hostState(on) != host.Connected {
			return fmt.Sprintf("Queued: the dispatcher runs on %s, which is unreachable right now. It gets the message when the host is back.", on), nil
		}
		return "Queued: the dispatcher gets the message when it is free.", nil
	}
	go d.SendFrom(text, from)
	return "Sent to the dispatcher.", nil
}

func claudePeerMessage(a *Agent, m map[string]any) bool {
	origin, _ := m["origin"].(map[string]any)
	if origin["kind"] != "peer" {
		return false
	}
	name, _ := origin["name"].(string)
	body, _ := origin["body"].(string)
	if a.hub == nil || a != a.hub.Dispatcher || strings.TrimSpace(body) == "" {
		return true
	}
	if name == "" {
		name, _ = origin["from"].(string)
	}
	a.addEntry(Entry{Kind: EntryUser, Text: fromSession(name, body), From: sessionOrigin + name})
	if !a.replaying && a.Meta.TurnBy == "background" {
		a.Meta.TurnBy = "session"
	}
	return true
}
