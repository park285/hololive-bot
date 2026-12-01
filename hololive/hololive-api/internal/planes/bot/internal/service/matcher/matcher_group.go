package matcher

import (
	"cmp"
	"context"
	"fmt"
	"slices"

	"github.com/park285/shared-go/core/stringutil"

	"github.com/kapu/hololive-shared/pkg/domain"
)

var groupAliases = map[string]string{
	"아소비":      "ASOBI★MAWARI-TAI!",
	"아소비대":     "ASOBI★MAWARI-TAI!",
	"아소비타이":    "ASOBI★MAWARI-TAI!",
	"아소비마와리타이": "ASOBI★MAWARI-TAI!",
	"리글로스":     "ReGLOSS",
	"리글":       "ReGLOSS",
	"플로글로우":    "FLOW GLOW",
	"플로우글로우":   "FLOW GLOW",
	"플글":       "FLOW GLOW",
	"holox":    "비밀결사 holoX",
	"홀록스":      "비밀결사 holoX",
	"홀로엑스":     "비밀결사 holoX",
	"어드벤트":     "Advent",
	"저스티스":     "Justice",
	"미스":       "Myth",
	"프로미스":     "Promise",
	"0기생":      "홀로라이브 0기생",
	"0기":       "홀로라이브 0기생",
	"1기생":      "홀로라이브 1기생",
	"1기":       "홀로라이브 1기생",
	"2기생":      "홀로라이브 2기생",
	"2기":       "홀로라이브 2기생",
	"3기생":      "홀로라이브 3기생",
	"3기":       "홀로라이브 3기생",
	"4기생":      "홀로라이브 4기생",
	"4기":       "홀로라이브 4기생",
	"5기생":      "홀로라이브 5기생",
	"5기":       "홀로라이브 5기생",
	"게이머즈":     "홀로라이브 게이머즈",
	"홀로게이머즈":   "홀로라이브 게이머즈",
	"gamers":   "홀로라이브 게이머즈",
	"에리어15":    "AREA15",
	"홀로로":      "holoro",
	"홀로히어로":    "holoh3ro",
}

type Group struct {
	Name    string
	Members []*domain.Member
}

func (g Group) ChannelIDs() []string {
	ids := make([]string, len(g.Members))
	for i, member := range g.Members {
		ids[i] = member.ChannelID
	}

	return ids
}

func (mm *Matcher) FindGroup(ctx context.Context, query string) (Group, error) {
	target := stringutil.NormalizeKey(query)
	if target == "" {
		return Group{}, nil
	}

	if unit, ok := groupAliases[target]; ok {
		target = stringutil.NormalizeKey(unit)
	}

	snapshot, err := mm.getSnapshot(ctx)
	if err != nil {
		return Group{}, fmt.Errorf("find group: %w", err)
	}

	var group Group

	seen := make(map[string]bool)
	add := func(entry *snapshotEntry) {
		candidate := entry.candidate
		if candidate.graduated || seen[candidate.channelID] {
			return
		}

		seen[candidate.channelID] = true
		group.Members = append(group.Members, candidate.member())
	}

	for _, entry := range snapshot.entries {
		if unit, ok := entry.unit(target); ok {
			group.Name = cmp.Or(group.Name, unit)

			add(entry)
		}
	}

	if len(group.Members) == 0 {
		return Group{}, nil
	}

	unitTerm := normalizeMatcherTerm(group.Name)
	for _, entry := range slices.Concat(snapshot.exactNames[unitTerm], snapshot.exactAliases[unitTerm]) {
		add(entry)
	}

	slices.SortFunc(group.Members, func(a, b *domain.Member) int { return cmp.Compare(a.ID, b.ID) })

	return group, nil
}

func (e *snapshotEntry) unit(target string) (string, bool) {
	i := slices.IndexFunc(e.units, func(unit string) bool { return stringutil.NormalizeKey(unit) == target })
	if i < 0 {
		return "", false
	}

	return e.units[i], true
}
