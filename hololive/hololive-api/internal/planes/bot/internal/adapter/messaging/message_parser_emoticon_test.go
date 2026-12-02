package messaging

import (
	"testing"

	"github.com/park285/iris-client-go/v6/webhook"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/emoticon"
)

func TestMessageAdapter_ParseEmoticonCommand(t *testing.T) {
	adapter := NewMessageAdapter("!")

	tests := []struct {
		name     string
		msg      string
		wantType botcommand.CommandType
		want     botcommand.EmoticonParams
	}{
		{
			name:     "bare packcon",
			msg:      "!팩콘",
			wantType: botcommand.CommandEmoticon,
			want:     botcommand.EmoticonParams{Pack: emoticon.PackPackcon},
		},
		{
			name:     "category or key query",
			msg:      "!팩콘 썰스",
			wantType: botcommand.CommandEmoticon,
			want:     botcommand.EmoticonParams{Pack: emoticon.PackPackcon, Query: "썰스"},
		},
		{
			name:     "category list sub argument",
			msg:      "!팩콘 욕 목록",
			wantType: botcommand.CommandEmoticon,
			want:     botcommand.EmoticonParams{Pack: emoticon.PackPackcon, Query: "욕", SubArg: "목록"},
		},
		{
			name:     "question mark key with leading zero width space",
			msg:      "\u200b !팩콘 ?",
			wantType: botcommand.CommandEmoticon,
			want:     botcommand.EmoticonParams{Pack: emoticon.PackPackcon, Query: "?"},
		},
		{
			name:     "non matching command",
			msg:      "!팩콘아님",
			wantType: botcommand.CommandUnknown,
		},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			parsed := adapter.ParseMessage(&webhook.Message{Msg: tc.msg})
			if parsed.Type != tc.wantType {
				t.Fatalf("ParseMessage(%q) type = %q, want %q", tc.msg, parsed.Type, tc.wantType)
			}

			if tc.wantType != botcommand.CommandEmoticon {
				return
			}

			got, ok := parsed.Params.(botcommand.EmoticonParams)
			if !ok {
				t.Fatalf("ParseMessage(%q) params type = %T, want EmoticonParams", tc.msg, parsed.Params)
			}

			if got != tc.want {
				t.Fatalf("ParseMessage(%q) params = %+v, want %+v", tc.msg, got, tc.want)
			}
		})
	}
}
