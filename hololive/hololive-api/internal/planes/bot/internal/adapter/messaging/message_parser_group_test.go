package messaging

import (
	"testing"

	"github.com/park285/iris-client-go/v6/webhook"
	"github.com/stretchr/testify/require"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
)

func TestParseMessage_GroupNamesReachMemberParam(t *testing.T) {
	t.Parallel()

	adapter := NewMessageAdapter("!")

	for msg, want := range map[string]botcommand.Params{
		"!스케쥴 아소비대":      botcommand.SchedulePosterParams{Member: "아소비대"},
		"!라이브 FLOW GLOW": botcommand.LiveParams{Member: "FLOW GLOW"},
		"!예정 3기생":        botcommand.UpcomingParams{Member: "3기생"},
		"!예정 3기 5":       botcommand.UpcomingParams{Member: "3기", Limit: 5},
		"!일정 0기 3":       botcommand.ScheduleParams{Member: "0기", Days: 3, RawCommand: "일정"},
		"!방송시간 5기":       botcommand.BroadcastTimeParams{Member: "5기"},
		"!방송시간 5기생 30일":  botcommand.BroadcastTimeParams{Member: "5기생", Days: 30},
		"!방송이력 아소비 게임":   botcommand.BroadcastHistoryParams{Member: "아소비", Type: "게임"},
		"!방송이력 4기 30일":   botcommand.BroadcastHistoryParams{Member: "4기", Days: 30},
	} {
		result := adapter.ParseMessage(&webhook.Message{Msg: msg})
		require.NotNil(t, result, msg)
		require.Equal(t, want, result.Params, msg)
	}
}
