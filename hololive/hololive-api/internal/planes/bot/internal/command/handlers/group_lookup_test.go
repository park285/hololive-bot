package handlers

import (
	"context"
	"errors"
	"log/slog"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging/formatter"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
	handlercore "github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/livequery"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/matcher"
	"github.com/kapu/hololive-shared/pkg/domain"
)

const (
	asobiUnit    = "ASOBI★MAWARI-TAI!"
	asobiQuery   = "아소비"
	kyokoChannel = "ch-kyoko"
	melaChannel  = "ch-mela"
	melaName     = "Achichi Mela"
)

var asobiChannelIDs = []string{"ch-asobi", kyokoChannel, melaChannel}

func asobiGroupMatcher() *matcher.Matcher {
	unit := []string{asobiUnit}

	return matcher.NewMatcher(newContextAwareMemberProvider([]*domain.Member{
		{ID: 27, ChannelID: "ch-asobi", Name: asobiUnit, ShortKoreanName: asobiQuery, Aliases: &domain.Aliases{Ko: []string{asobiQuery}}, Units: unit},
		{ID: 62, ChannelID: melaChannel, Name: melaName, ShortKoreanName: "메라", Units: unit},
		{ID: 61, ChannelID: kyokoChannel, Name: "Hyakuto Kyoko", ShortKoreanName: "쿄코", Units: unit},
		{ID: 63, ChannelID: "ch-gone", Name: "Graduated", IsGraduated: true, Units: unit},
		{ID: 37, ChannelID: testChannelMiko, Name: "Miko", NameKo: "사쿠라 미코", ShortKoreanName: "미코"},
	}), slog.New(slog.DiscardHandler))
}

type groupReplies struct {
	messages []string
	errors   []string
}

func groupTestDeps(replies *groupReplies) *handlercore.Dependencies {
	return &handlercore.Dependencies{
		Matcher:       asobiGroupMatcher(),
		CollabMembers: collabMembersStub{},
		Formatter:     formatter.NewResponseFormatter("!", nil),
		SendMessage: func(_ context.Context, _, message string) error {
			replies.messages = append(replies.messages, message)

			return nil
		},
		SendError: func(_ context.Context, _, key string) error {
			replies.errors = append(replies.errors, key)

			return nil
		},
		Logger: slog.New(slog.DiscardHandler),
	}
}

type channelScheduleStub struct {
	streams map[string][]*domain.Stream
	err     error
	calls   []string
}

func (s *channelScheduleStub) GetUpcomingStreams(context.Context, int) ([]*domain.Stream, error) {
	return nil, nil
}

func (s *channelScheduleStub) GetChannelSchedule(_ context.Context, channelID string, _ int, _ bool) ([]*domain.Stream, error) {
	s.calls = append(s.calls, channelID)

	return s.streams[channelID], s.err
}

func TestLiveCommandQueriesEveryActiveGroupChannel(t *testing.T) {
	recorder := &liveQueryRequestRecorder{}
	deps, _, text := liveCardTestDeps(t, nil)

	deps.LiveQuery = recorder
	deps.Matcher = asobiGroupMatcher()

	if err := NewLiveCommand(deps).Execute(t.Context(), &botcommand.CommandContext{Room: testRoomID}, botcommand.LiveParams{Member: asobiQuery}); err != nil {
		t.Fatal(err)
	}

	if recorder.request.Scope != livequery.Member || !slices.Equal(recorder.request.ChannelIDs, asobiChannelIDs) || recorder.request.MemberName != "" {
		t.Fatalf("request = %+v, want the active group channels without a member name override", recorder.request)
	}

	deps.LiveQuery = &liveQueryStub{result: livequery.Result{Status: livequery.Complete}}

	if err := NewLiveCommand(deps).Execute(t.Context(), &botcommand.CommandContext{Room: testRoomID}, botcommand.LiveParams{Member: asobiQuery}); err != nil {
		t.Fatal(err)
	}

	if !strings.Contains(*text, asobiUnit) {
		t.Fatalf("message = %q, want the group name in the not-live reply", *text)
	}
}

func TestUpcomingCommandListsOnlyGroupStreams(t *testing.T) {
	replies := &groupReplies{}
	deps := groupTestDeps(replies)

	deps.Holodex = &upcomingStreamProviderStub{upcomingStreams: []*domain.Stream{
		{ID: "v-kyoko", ChannelID: kyokoChannel, Title: "쿄코 방송"},
		{ID: "v-miko", ChannelID: testChannelMiko, Title: "미코 방송"},
		{ID: "v-mela", ChannelID: melaChannel, Title: "메라 방송"},
	}}
	deps.Formatter = formatter.NewResponseFormatter("!", setupUpcomingTestRenderer(t))

	if err := NewUpcomingCommand(deps).Execute(t.Context(), &botcommand.CommandContext{Room: testRoomID}, botcommand.UpcomingParams{Member: asobiQuery}); err != nil {
		t.Fatal(err)
	}

	if len(replies.messages) != 1 {
		t.Fatalf("replies = %+v, want one list", replies)
	}

	message := replies.messages[0]
	if !strings.Contains(message, "쿄코|쿄코 방송") || !strings.Contains(message, "메라|메라 방송") || strings.Contains(message, "미코 방송") {
		t.Fatalf("message = %q, want only group streams with member names", message)
	}
}

func TestScheduleCommandBundlesGroupMembersWithStreams(t *testing.T) {
	holodex := &channelScheduleStub{streams: map[string][]*domain.Stream{
		melaChannel:  {{ID: "v-mela", ChannelID: melaChannel, Title: "메라 일정"}},
		kyokoChannel: {{ID: "v-kyoko", ChannelID: kyokoChannel, Title: "쿄코 일정"}},
	}}
	replies := &groupReplies{}
	deps := groupTestDeps(replies)

	deps.Holodex = holodex
	deps.Formatter = formatter.NewResponseFormatter("!", setupScheduleTestRenderer(t))

	if err := NewScheduleCommand(deps).Execute(t.Context(), &botcommand.CommandContext{Room: testRoomID}, botcommand.ScheduleParams{Member: asobiQuery, Days: 7}); err != nil {
		t.Fatal(err)
	}

	if !slices.Equal(holodex.calls, asobiChannelIDs) || len(replies.messages) != 1 {
		t.Fatalf("calls = %v, replies = %+v, want one bundled message", holodex.calls, replies)
	}

	message := replies.messages[0]
	if !strings.HasPrefix(message, "📅 "+asobiUnit+" 그룹 일정 · 2개 · 7일 이내") || !strings.HasSuffix(message, "예정 없음: "+asobiQuery) {
		t.Fatalf("message = %q, want a group heading and the members without streams", message)
	}

	kyoko, mela := strings.Index(message, "쿄코 · 1개"), strings.Index(message, "메라 · 1개")
	if kyoko < 0 || mela < kyoko || strings.Count(message, "📅") != 1 {
		t.Fatalf("message = %q, want member subsections in ID order under one heading", message)
	}

	holodex.streams, holodex.calls, replies.messages = nil, nil, nil

	if err := NewScheduleCommand(deps).Execute(t.Context(), &botcommand.CommandContext{Room: testRoomID}, botcommand.ScheduleParams{Member: asobiQuery, Days: 7}); err != nil {
		t.Fatal(err)
	}

	if len(replies.messages) != 1 || len(replies.errors) != 0 {
		t.Fatalf("replies = %+v, want one empty schedule reply for the group", replies)
	}
}

func TestScheduleCommandSendsNoGroupScheduleWhenALookupFails(t *testing.T) {
	replies := &groupReplies{}
	deps := groupTestDeps(replies)

	deps.Holodex = &channelScheduleStub{err: errors.New("holodex down")}

	if err := NewScheduleCommand(deps).Execute(t.Context(), &botcommand.CommandContext{Room: testRoomID}, botcommand.ScheduleParams{Member: asobiQuery, Days: 7}); err != nil {
		t.Fatal(err)
	}

	if len(replies.messages) != 0 || !slices.Equal(replies.errors, []string{messaging.ErrScheduleQueryFailed}) {
		t.Fatalf("replies = %+v, want only the query failure", replies)
	}
}

func TestBroadcastHistoryCommandQueriesGroupChannels(t *testing.T) {
	repo := &stubBroadcastHistoryRepository{entries: []handlercore.BroadcastHistoryEntry{
		{VideoID: "AqxEw3kXcgU", ChannelID: kyokoChannel, MemberName: "쿄코", Title: "쿄코 방송"},
		{VideoID: "BqxEw3kXcgU", ChannelID: melaChannel, MemberName: "메라", Title: "메라 방송"},
	}}
	replies := &groupReplies{}
	deps := groupTestDeps(replies)

	deps.BroadcastHistory = repo

	if err := NewBroadcastHistoryCommand(deps).Execute(t.Context(), &botcommand.CommandContext{Room: testHistoryRoom}, botcommand.BroadcastHistoryParams{Member: asobiQuery}); err != nil {
		t.Fatal(err)
	}

	if !slices.Equal(repo.listQuery.ChannelIDs, asobiChannelIDs) || len(replies.messages) != 1 {
		t.Fatalf("query = %+v, replies = %+v, want group channels and one reply", repo.listQuery, replies)
	}

	message := replies.messages[0]
	if !strings.Contains(message, "멤버: "+asobiUnit) || !strings.Contains(message, "] 쿄코\n쿄코 방송") || !strings.Contains(message, "] 메라\n메라 방송") {
		t.Fatalf("message = %q, want the group filter and each member on its broadcast", message)
	}
}

func TestBroadcastTimeCommandLabelsEachGroupBroadcast(t *testing.T) {
	start := time.Now().Add(-3 * time.Hour)
	end := start.Add(time.Hour)
	repo := &stubBroadcastHistoryRepository{entries: []handlercore.BroadcastHistoryEntry{
		{VideoID: "v-kyoko", ChannelID: kyokoChannel, MemberName: "쿄코", StartedAt: &start, EndedAt: &end},
		{VideoID: "v-mela", ChannelID: melaChannel, MemberName: "메라", StartedAt: &start, EndedAt: &end},
	}}
	replies := &groupReplies{}
	deps := groupTestDeps(replies)

	deps.BroadcastHistory = repo

	if err := NewBroadcastTimeCommand(deps).Execute(t.Context(), &botcommand.CommandContext{Room: testHistoryRoom}, botcommand.BroadcastTimeParams{Member: asobiQuery}); err != nil {
		t.Fatal(err)
	}

	if !slices.Equal(repo.listQuery.ChannelIDs, asobiChannelIDs) || len(replies.messages) != 1 {
		t.Fatalf("query = %+v, replies = %+v", repo.listQuery, replies)
	}

	message := replies.messages[0]
	if !strings.Contains(message, "📅 "+asobiUnit+" 방송시간") || !strings.Contains(message, "1 · 쿄코 · ") || !strings.Contains(message, "2 · 메라 · ") {
		t.Fatalf("message = %q, want the group header and member on each line", message)
	}
}
