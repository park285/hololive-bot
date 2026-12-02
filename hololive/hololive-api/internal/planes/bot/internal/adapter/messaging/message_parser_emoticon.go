package messaging

import (
	"strings"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/emoticon"
)

var emoticonPackByCommand = map[string]string{
	"팩콘": emoticon.PackPackcon,
}

func (ma *MessageAdapter) tryEmoticonCommand(command string, args []string, raw string) (*ParsedCommand, bool) {
	pack, ok := emoticonPackByCommand[command]
	if !ok {
		return nil, false
	}

	params := botcommand.EmoticonParams{Pack: pack}

	if len(args) > 0 {
		params.Query = strings.TrimSpace(args[0])
	}

	if len(args) > 1 {
		params.SubArg = strings.TrimSpace(strings.Join(args[1:], " "))
	}

	return &ParsedCommand{
		Type:       botcommand.CommandEmoticon,
		Params:     params,
		RawMessage: raw,
	}, true
}
