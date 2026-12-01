package matcher

import (
	"log/slog"
	"slices"
	"testing"

	"github.com/kapu/hololive-shared/pkg/domain"
)

func TestFindGroupResolvesUnitsAndAliases(t *testing.T) {
	const regloss = "ReGLOSS"

	members := []*domain.Member{
		{ID: 40, ChannelID: "ch-ao", Name: "Hiodoshi Ao", Units: []string{regloss}},
		{ID: 39, ChannelID: "ch-kanade", Name: "Otonose Kanade", Units: []string{regloss}},
		{ID: 41, ChannelID: "ch-old", Name: "Graduated", IsGraduated: true, Units: []string{regloss}},
		{ID: 50, ChannelID: "ch-riona", Name: "Isaki Riona", Units: []string{"FLOW GLOW"}},
		{ID: 27, ChannelID: "ch-asobi", Name: "ASOBI★MAWARI-TAI!", Aliases: &domain.Aliases{Ko: []string{"아소비"}}, Units: []string{"ASOBI★MAWARI-TAI!"}},
		{ID: 61, ChannelID: "ch-kyoko", Name: "Hyakuto Kyoko", Units: []string{"ASOBI★MAWARI-TAI!"}},
		{ID: 70, ChannelID: "ch-sayaka", Name: "Hanazono Sayaka", Units: []string{"holoAN"}},
		{ID: 80, ChannelID: "ch-shion", Name: "Murasaki Shion", IsGraduated: true, Units: []string{"홀로라이브 2기생"}},
		{ID: 37, ChannelID: "ch-miko", Name: "Sakura Miko", NameKo: "사쿠라 미코", Units: []string{"홀로라이브 0기생"}},
		{ID: 90, ChannelID: "ch-devis-regloss", Name: "DEV_IS ReGLOSS", Aliases: &domain.Aliases{Ja: []string{regloss}, Ko: []string{"리글로스"}}},
		{ID: 91, ChannelID: "ch-holoan-room", Name: "holoAN"},
	}
	mm := NewMatcher(newStubMemberProvider(members), slog.New(slog.DiscardHandler))

	for _, tc := range []struct {
		query string
		name  string
		want  []int
	}{
		{"리글로스", regloss, []int{39, 40, 90}},
		{regloss, regloss, []int{39, 40, 90}},
		{"flow glow", "FLOW GLOW", []int{50}},
		{"FLOWGLOW", "FLOW GLOW", []int{50}},
		{"아소비", "ASOBI★MAWARI-TAI!", []int{27, 61}},
		{"holoan", "holoAN", []int{70, 91}},
		{"0기생", "홀로라이브 0기생", []int{37}},
		{"2기생", "", nil},
		{"저스티스", "", nil},
		{"미코", "", nil},
		{"사쿠라 미코", "", nil},
		{"  ", "", nil},
	} {
		group, err := mm.FindGroup(t.Context(), tc.query)
		if err != nil {
			t.Fatalf("%q: %v", tc.query, err)
		}

		ids := make([]int, 0, len(group.Members))
		for _, member := range group.Members {
			ids = append(ids, member.ID)
		}

		if group.Name != tc.name || !slices.Equal(ids, tc.want) {
			t.Fatalf("%q: group = %q %v, want %q %v", tc.query, group.Name, ids, tc.name, tc.want)
		}
	}
}
