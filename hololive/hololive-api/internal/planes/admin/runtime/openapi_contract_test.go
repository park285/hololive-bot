package adminruntime

import (
	"encoding/base64"
	"encoding/json/jsontext"
	jsonv2 "encoding/json/v2"
	"errors"
	"fmt"
	"math"
	"mime"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/stretchr/testify/require"

	"github.com/kapu/hololive-api/internal/service/scheduleposter"
)

const roomsPath = "/api/holo/rooms"

type adminOpenAPI struct {
	Paths      map[string]map[string]openAPIOperation `json:"paths"`
	Components struct {
		Schemas map[string]jsontext.Value `json:"schemas"`
	} `json:"components"`
}

type openAPIOperation struct {
	RequestBody struct {
		Content map[string]struct {
			Schema jsontext.Value `json:"schema"`
		} `json:"content"`
	} `json:"requestBody"`
	Responses map[string]struct {
		Content map[string]struct {
			Schema jsontext.Value `json:"schema"`
		} `json:"content"`
	} `json:"responses"`
}

func loadAdminOpenAPI(t *testing.T) *adminOpenAPI {
	t.Helper()

	_, file, _, ok := runtime.Caller(0)
	if !ok {
		t.Fatal("resolve test source path")
	}

	root, err := os.OpenRoot(filepath.Join(filepath.Dir(file), "..", "..", "..", "..", "..", "..", "docs", "current", "contracts"))
	if err != nil {
		t.Fatalf("open contracts directory: %v", err)
	}

	t.Cleanup(func() {
		if closeErr := root.Close(); closeErr != nil {
			t.Error(closeErr)
		}
	})

	raw, err := root.ReadFile("admin-api.openapi.json")
	if err != nil {
		t.Fatalf("read admin OpenAPI: %v", err)
	}

	var spec adminOpenAPI

	if err := jsonv2.Unmarshal(raw, &spec); err != nil {
		t.Fatalf("decode admin OpenAPI: %v", err)
	}

	return &spec
}

func (s *adminOpenAPI) assertResponse(t *testing.T, method, path string, rec *httptest.ResponseRecorder) {
	t.Helper()

	operation, ok := s.Paths[path][strings.ToLower(method)]
	if !ok {
		t.Fatalf("contract has no operation %s %s", method, path)
	}

	status, body := rec.Code, rec.Body.Bytes()

	response, ok := operation.Responses[strconv.Itoa(status)]
	if !ok {
		response, ok = operation.Responses["default"]
	}

	if !ok {
		t.Fatalf("contract has no %d response for %s %s", status, method, path)
	}

	mediaType, _, err := mime.ParseMediaType(rec.Header().Get("Content-Type"))
	if err != nil {
		t.Fatalf("%s %s %d content type: %v", method, path, status, err)
	}

	content, ok := response.Content[mediaType]
	if !ok {
		t.Fatalf("%s %s %d content type %q is not in the contract", method, path, status, mediaType)
	}

	if mediaType != "application/json" {
		if len(content.Schema) != 0 || len(body) == 0 {
			t.Fatalf("%s %s %d %s body must be non-empty bytes without a schema", method, path, status, mediaType)
		}

		return
	}

	var value any

	if err := jsonv2.Unmarshal(body, &value, preserveNumbers); err != nil {
		t.Fatalf("%s %s %d body is not JSON: %v: %s", method, path, status, err, body)
	}

	if err := s.check(content.Schema, value, "$"); err != nil {
		t.Fatalf("%s %s %d body violates contract: %v: %s", method, path, status, err, body)
	}
}

func (s *adminOpenAPI) assertRequest(t *testing.T, method, path, body string, accepted bool) {
	t.Helper()

	schema := s.Paths[path][strings.ToLower(method)].RequestBody.Content["application/json"].Schema
	if len(schema) == 0 {
		t.Fatalf("contract has no request body for %s %s", method, path)
	}

	var value any

	if err := jsonv2.Unmarshal([]byte(body), &value, preserveNumbers); err != nil {
		t.Fatalf("%s %s request is not JSON: %v: %s", method, path, err, body)
	}

	err := s.check(schema, value, "$")

	switch {
	case accepted && err != nil:
		t.Fatalf("%s %s producer accepted a request the contract rejects: %v: %s", method, path, err, body)
	case !accepted && err == nil:
		t.Fatalf("%s %s producer rejected a request the contract accepts: %s", method, path, body)
	}
}

type jsonNumber string

var preserveNumbers = jsonv2.WithUnmarshalers(jsonv2.UnmarshalFromFunc(func(dec *jsontext.Decoder, value *any) error {
	if dec.PeekKind() != '0' {
		return errors.ErrUnsupported
	}

	raw, err := dec.ReadValue()
	if err != nil {
		return err
	}

	*value = jsonNumber(raw)

	return nil
}))

type jsonSchema struct {
	Ref                  string                    `json:"$ref"`
	Type                 jsontext.Value            `json:"type"`
	Properties           map[string]jsontext.Value `json:"properties"`
	Required             []string                  `json:"required"`
	AdditionalProperties jsontext.Value            `json:"additionalProperties"`
	Items                jsontext.Value            `json:"items"`
	Enum                 []any                     `json:"enum"`
	Const                any                       `json:"const"`
	Pattern              string                    `json:"pattern"`
	MinLength            *int                      `json:"minLength"`
	MaxLength            *int                      `json:"maxLength"`
	Minimum              *float64                  `json:"minimum"`
	Maximum              *float64                  `json:"maximum"`
	MinItems             *int                      `json:"minItems"`
	MaxItems             *int                      `json:"maxItems"`
}

func (s *adminOpenAPI) check(raw jsontext.Value, value any, at string) error {
	var schema jsonSchema

	if err := jsonv2.Unmarshal(raw, &schema, preserveNumbers); err != nil {
		return fmt.Errorf("%s: decode schema: %w", at, err)
	}

	if schema.Ref != "" {
		target, ok := s.Components.Schemas[strings.TrimPrefix(schema.Ref, "#/components/schemas/")]
		if !ok {
			return fmt.Errorf("%s: unresolved %s", at, schema.Ref)
		}

		return s.check(target, value, at)
	}

	if err := checkType(schema.Type, value, at); err != nil {
		return err
	}

	if schema.Const != nil && fmt.Sprint(schema.Const) != fmt.Sprint(value) {
		return fmt.Errorf("%s: %v is not const %v", at, value, schema.Const)
	}

	if schema.Enum != nil && !slices.ContainsFunc(schema.Enum, func(item any) bool { return fmt.Sprint(item) == fmt.Sprint(value) }) {
		return fmt.Errorf("%s: %v is not in enum %v", at, value, schema.Enum)
	}

	switch typed := value.(type) {
	case string:
		return checkString(&schema, typed, at)
	case jsonNumber:
		return checkNumber(&schema, typed, at)
	case []any:
		return s.checkArray(&schema, typed, at)
	case map[string]any:
		return s.checkObject(&schema, typed, at)
	}

	return nil
}

func checkType(raw jsontext.Value, value any, at string) error {
	if len(raw) == 0 {
		return nil
	}

	var types []string

	if err := jsonv2.Unmarshal(raw, &types); err != nil {
		var single string

		if err := jsonv2.Unmarshal(raw, &single); err != nil {
			return fmt.Errorf("%s: decode type: %w", at, err)
		}

		types = []string{single}
	}

	actual := jsonType(value)
	if slices.Contains(types, actual) || (actual == "integer" && slices.Contains(types, "number")) {
		return nil
	}

	return fmt.Errorf("%s: type %s, want %v", at, actual, types)
}

func jsonType(value any) string {
	switch typed := value.(type) {
	case nil:
		return "null"
	case bool:
		return "boolean"
	case string:
		return "string"
	case jsonNumber:
		if _, err := strconv.ParseInt(string(typed), 10, 64); err == nil {
			return "integer"
		}

		return "number"
	case []any:
		return "array"
	case map[string]any:
		return "object"
	}

	return fmt.Sprintf("%T", value)
}

func checkString(schema *jsonSchema, value, at string) error {
	length := utf8.RuneCountInString(value)
	if schema.MinLength != nil && length < *schema.MinLength {
		return fmt.Errorf("%s: length %d < minLength %d", at, length, *schema.MinLength)
	}

	if schema.MaxLength != nil && length > *schema.MaxLength {
		return fmt.Errorf("%s: length %d > maxLength %d", at, length, *schema.MaxLength)
	}

	if schema.Pattern != "" && !regexp.MustCompile(schema.Pattern).MatchString(value) {
		return fmt.Errorf("%s: %q does not match %s", at, value, schema.Pattern)
	}

	return nil
}

func checkNumber(schema *jsonSchema, value jsonNumber, at string) error {
	number, err := strconv.ParseFloat(string(value), 64)
	if err != nil || math.IsInf(number, 0) {
		return fmt.Errorf("%s: invalid number %s", at, value)
	}

	if schema.Minimum != nil && number < *schema.Minimum {
		return fmt.Errorf("%s: %s < minimum %v", at, value, *schema.Minimum)
	}

	if schema.Maximum != nil && number > *schema.Maximum {
		return fmt.Errorf("%s: %s > maximum %v", at, value, *schema.Maximum)
	}

	return nil
}

func (s *adminOpenAPI) checkArray(schema *jsonSchema, value []any, at string) error {
	if schema.MinItems != nil && len(value) < *schema.MinItems {
		return fmt.Errorf("%s: %d items < minItems %d", at, len(value), *schema.MinItems)
	}

	if schema.MaxItems != nil && len(value) > *schema.MaxItems {
		return fmt.Errorf("%s: %d items > maxItems %d", at, len(value), *schema.MaxItems)
	}

	if len(schema.Items) == 0 {
		return nil
	}

	for i, item := range value {
		if err := s.check(schema.Items, item, fmt.Sprintf("%s[%d]", at, i)); err != nil {
			return err
		}
	}

	return nil
}

func (s *adminOpenAPI) checkObject(schema *jsonSchema, value map[string]any, at string) error {
	for _, name := range schema.Required {
		if _, ok := value[name]; !ok {
			return fmt.Errorf("%s: missing required %q", at, name)
		}
	}

	for name, item := range value {
		property, ok := schema.Properties[name]
		if ok {
			if err := s.check(property, item, at+"."+name); err != nil {
				return err
			}

			continue
		}

		switch string(schema.AdditionalProperties) {
		case "", "true":
		case "false":
			return fmt.Errorf("%s: unexpected property %q", at, name)
		default:
			if err := s.check(schema.AdditionalProperties, item, at+"."+name); err != nil {
				return err
			}
		}
	}

	return nil
}

func TestRoomOperationsMatchAdminOpenAPI(t *testing.T) {
	spec := loadAdminOpenAPI(t)
	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	_, err := pool.Exec(t.Context(), "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at) VALUES ('-3013', 'room_not_joined', now())")
	require.NoError(t, err)

	steps := []struct {
		method, path, body string
		status             int
	}{
		{http.MethodGet, roomsPath, "", http.StatusOK},
		{http.MethodPost, roomsPath, `{"room":"3010","mode":"whitelist"}`, http.StatusOK},
		{http.MethodPost, roomsPath, `{"room":"3010","mode":"whitelist"}`, http.StatusOK},
		{http.MethodPost, roomsPath, `{"room":"3011","mode":"blacklist"}`, http.StatusConflict},
		{http.MethodPost, roomsPath, `{"room":"room name","mode":"whitelist"}`, http.StatusBadRequest},
		{http.MethodPost, roomsPath, `{"room":"3012"}`, http.StatusBadRequest},
		{http.MethodPost, roomsPath, `{"room":"3012","mode":"graylist"}`, http.StatusBadRequest},
		{http.MethodPost, roomsPath, `{"room":"3012","mode":"whitelist","note":"ignored"}`, http.StatusOK},
		{http.MethodGet, roomsPath, "", http.StatusOK},
		{http.MethodDelete, roomsPath, `{"room":"3010","mode":"whitelist"}`, http.StatusOK},
		{http.MethodDelete, roomsPath, `{"room":"3010","mode":"whitelist"}`, http.StatusOK},
		{http.MethodDelete, roomsPath, `{"room":"","mode":"whitelist"}`, http.StatusBadRequest},
		{http.MethodGet, "/api/holo/rooms/joined", "", http.StatusOK},
		{http.MethodPost, "/api/holo/rooms/acl", `{"enabled":true,"mode":"blacklist"}`, http.StatusOK},
		{http.MethodPost, "/api/holo/rooms/acl", `{"mode":"graylist"}`, http.StatusBadRequest},
		{http.MethodPost, "/api/holo/rooms/acl", `{"enabled":"yes"}`, http.StatusBadRequest},
	}

	for _, step := range steps {
		rec := serve(step.method, step.path, step.body)
		if rec.Code != step.status {
			t.Fatalf("%s %s %s = %d %s, want %d", step.method, step.path, step.body, rec.Code, rec.Body.String(), step.status)
		}

		if step.body != "" {
			spec.assertRequest(t, step.method, step.path, step.body, rec.Code != http.StatusBadRequest)
		}

		spec.assertResponse(t, step.method, step.path, rec)
	}

	const pausesPath, pauseRoute = "/api/holo/rooms/delivery-pauses", "/api/holo/rooms/delivery-pauses/{roomId}"

	pauseSteps := []struct {
		method, path, route, want string
		status                    int
	}{
		{http.MethodGet, pausesPath, pausesPath, `"roomId":"-3013"`, http.StatusOK},
		{http.MethodDelete, pausesPath + "/-3013", pauseRoute, `"resumed":true`, http.StatusOK},
		{http.MethodDelete, pausesPath + "/-3013", pauseRoute, `"resumed":false`, http.StatusOK},
		{http.MethodGet, pausesPath, pausesPath, `"pauses":[]`, http.StatusOK},
		{http.MethodDelete, pausesPath + "/room", pauseRoute, `"error"`, http.StatusBadRequest},
	}

	for _, step := range pauseSteps {
		rec := serve(step.method, step.path, "")
		if rec.Code != step.status || !strings.Contains(rec.Body.String(), step.want) {
			t.Fatalf("%s %s = %d %s, want %d containing %s", step.method, step.path, rec.Code, rec.Body.String(), step.status, step.want)
		}

		spec.assertResponse(t, step.method, step.route, rec)
	}
}

func seedSchedulePosterSources(t *testing.T, pool *pgxpool.Pool, store *scheduleposter.Store) {
	t.Helper()

	_, err := store.InsertCandidates(t.Context(), []scheduleposter.Candidate{{
		ID: 2119784604752343207, ChannelID: "UCROQtXcp2loQEmvpe5rhJzQ", XUserID: "2054825907916054528",
		PostURL: "https://x.com/i/status/2119784604752343207", ImageURL: "https://pbs.twimg.com/media/a.jpg?name=orig",
		TextExcerpt: "週間スケジュール", PostedAt: time.Date(2026, time.November, 9, 3, 0, 0, 0, time.UTC),
	}}, false)
	if err != nil {
		t.Fatal(err)
	}

	const melaChannel = "UC8eitCE9Z6EwUCs-VUi1blg"

	_, err = pool.Exec(t.Context(), `INSERT INTO schedule_posters (id, source, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt)
		VALUES (7, 'youtube_community', $1, '', 'https://www.youtube.com/post/UgkxSchedule', 'https://yt3.ggpht.com/poster=s0', now(), 'スケジュール')`,
		melaChannel)
	if err != nil {
		t.Fatal(err)
	}

	_, err = store.InsertThumbnailCandidates(t.Context(), []scheduleposter.ThumbnailCandidate{{
		ChannelID: melaChannel, VideoID: "4uuYjSf0rpU", Image: scheduleposter.Image{MIME: "image/jpeg", Data: []byte("thumbnail")}, PostedAt: time.Now(),
	}}, false)
	if err != nil {
		t.Fatal(err)
	}
}

func TestSchedulePosterOperationsMatchAdminOpenAPI(t *testing.T) {
	spec := loadAdminOpenAPI(t)
	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	store, err := scheduleposter.NewStore(pool)
	if err != nil {
		t.Fatal(err)
	}

	seedSchedulePosterSources(t, pool, store)

	var thumbnail string

	if err := pool.QueryRow(t.Context(), `SELECT id::text FROM schedule_posters WHERE source = 'youtube_thumbnail'`).Scan(&thumbnail); err != nil {
		t.Fatal(err)
	}

	const (
		base      = "/api/holo/schedule-posters"
		poster    = base + "/2119784604752343207"
		itemRoute = base + "/{id}"
	)

	const (
		invalidState = `{"error":"schedule poster state does not allow this change","code":"invalid_state"}`
		invalidWeek  = `{"error":"week must span at most 7 days within 7 days of the post","code":"invalid_week"}`
	)

	steps := []schedulePosterStep{
		{http.MethodGet, base + "/summary", base + "/summary", "", http.StatusOK, "", ""},
		{http.MethodGet, base + "?status=pending_review", base, "", http.StatusOK, "", ""},
		{http.MethodGet, base + "?status=unknown", base, "", http.StatusBadRequest, "", ""},
		{http.MethodGet, poster, itemRoute, "", http.StatusOK, "", ""},
		{http.MethodGet, base + "/1", itemRoute, "", http.StatusNotFound, "", ""},
		{http.MethodGet, base + "/" + thumbnail + "/image", itemRoute + "/image", "", http.StatusOK, "", ""},
		{http.MethodGet, poster + "/image", itemRoute + "/image", "", http.StatusNotFound, "", ""},
		{http.MethodGet, base + "/1/image", itemRoute + "/image", "", http.StatusNotFound, "", ""},
		{http.MethodGet, base + "/01/image", itemRoute + "/image", "", http.StatusBadRequest, "", ""},
		{http.MethodGet, poster + "/rows", itemRoute + "/rows", "", http.StatusOK, "", ""},
		{http.MethodPost, poster + "/confirm", itemRoute + "/confirm", `{"expectedRevision":"2","weekStart":"2026-11-09","weekEnd":"2026-11-15"}`, http.StatusConflict, "", ""},
		{http.MethodPost, poster + "/confirm", itemRoute + "/confirm", `{"expectedRevision":"1","weekStart":"2026-12-07","weekEnd":"2026-12-13"}`, http.StatusConflict, "", ""},
		{http.MethodPost, poster + "/confirm", itemRoute + "/confirm", `{"expectedRevision":"1","weekStart":"11/9"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/week", itemRoute + "/week", `{"expectedRevision":"1","weekStart":"2026-11-09","weekEnd":"2026-11-15"}`, http.StatusConflict, "", invalidState},
		{http.MethodPost, poster + "/confirm", itemRoute + "/confirm", `{"expectedRevision":"1","weekStart":"2026-11-09","weekEnd":"2026-11-15"}`, http.StatusOK, "", ""},
		{http.MethodGet, base + "?status=confirmed&weekStart=2026-11-15", base, "", http.StatusOK, "", ""},
		{http.MethodGet, base + "?status=confirmed&weekStart=2026-11-16", base, "", http.StatusOK, "", `{"posters":[]}`},
		{http.MethodGet, base + "?status=pending_review&weekStart=2026-11-09", base, "", http.StatusBadRequest, "", ""},
		{http.MethodGet, base + "?status=confirmed&weekStart=11/9", base, "", http.StatusBadRequest, "", ""},
		{http.MethodGet, base + "?status=confirmed&weekStart=2026-02-30", base, "", http.StatusBadRequest, "", ""},
		{http.MethodGet, base + "?status=confirmed&weekStart=2026-11-09&weekStart=2026-11-16", base, "", http.StatusBadRequest, "", ""},
		{http.MethodGet, base + "?status=confirmed&limit=10", base, "", http.StatusBadRequest, "", ""},
		{http.MethodGet, poster, itemRoute, "", http.StatusOK, "", ""},
		{http.MethodGet, poster + "/rows", itemRoute + "/rows", "", http.StatusOK, "", ""},
		{http.MethodPost, poster + "/week", itemRoute + "/week", `{"expectedRevision":"2","weekStart":"2026-11-23","weekEnd":"2026-11-29"}`, http.StatusConflict, "", invalidWeek},
		{http.MethodPost, poster + "/week", itemRoute + "/week", `{"expectedRevision":"2","weekStart":"11/16"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/week", itemRoute + "/week", `{"expectedRevision":"2","weekStart":"2026-11-16","weekEnd":"2026-11-22"}`, http.StatusOK, "", ""},
		{http.MethodPost, poster + "/reject", itemRoute + "/reject", `{"expectedRevision":"x"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/reject", itemRoute + "/reject", `{"expectedRevision":"3","note":"x"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/reject", itemRoute + "/reject", `{"expectedRevision":"3"}`, http.StatusOK, "", ""},
		{http.MethodGet, base + "?status=rejected", base, "", http.StatusOK, "", ""},
		{http.MethodGet, base + "/summary", base + "/summary", "", http.StatusOK, "", ""},
	}

	spec.runSteps(t, serve, pool, steps)
}

type schedulePosterStep struct {
	method, path, route, body string
	status                    int
	prepare, response         string
}

func (s *adminOpenAPI) runSteps(t *testing.T, serve adminTestServe, pool *pgxpool.Pool, steps []schedulePosterStep) {
	t.Helper()

	for _, step := range steps {
		if step.prepare != "" {
			if _, err := pool.Exec(t.Context(), step.prepare); err != nil {
				t.Fatal(err)
			}
		}

		rec := serve(step.method, step.path, step.body)
		if rec.Code != step.status {
			t.Fatalf("%s %s %s = %d %s, want %d", step.method, step.path, step.body, rec.Code, rec.Body.String(), step.status)
		}

		if step.response != "" {
			require.JSONEq(t, step.response, rec.Body.String(), "%s %s", step.method, step.path)
		}

		if step.body != "" {
			s.assertRequest(t, step.method, step.route, step.body, rec.Code != http.StatusBadRequest)
		}

		s.assertResponse(t, step.method, step.route, rec)
	}
}

type posterChangesFixture struct {
	posterID, revision                         int64
	matched, stale, unrelated, unjudged, early int64
	judgeFailed, matchFailed, nextWeek         int64
	movedOut                                   int64
	weekStart                                  time.Time
	rowsAt, changesAt                          time.Time
	postedAt                                   map[int64]time.Time
}

func seedPosterChanges(t *testing.T, pool *pgxpool.Pool, store *scheduleposter.Store) posterChangesFixture {
	t.Helper()

	const channel = "UCROQtXcp2loQEmvpe5rhJzQ"

	now := time.Now().UTC().Truncate(time.Second)
	posterAt := now.Add(-2 * time.Hour)
	jstDay := posterAt.In(time.FixedZone("JST", 9*60*60))
	weekStart := time.Date(jstDay.Year(), jstDay.Month(), jstDay.Day(), 0, 0, 0, 0, time.UTC)

	fx := posterChangesFixture{
		posterID: 2119784604752343300, matched: 2119784604752343310, stale: 2119784604752343320,
		unrelated: 2119784604752343330, unjudged: 2119784604752343340, early: 2119784604752343350,
		weekStart: weekStart, rowsAt: now.Add(-90 * time.Minute),
	}

	fx.postedAt = map[int64]time.Time{
		fx.unjudged: now.Add(-40 * time.Minute), fx.unrelated: now.Add(-50 * time.Minute),
		fx.matched: now.Add(-60 * time.Minute), fx.stale: now.Add(-70 * time.Minute), fx.early: posterAt.Add(-time.Minute),
	}

	_, err := store.InsertCandidates(t.Context(), []scheduleposter.Candidate{{
		ID: fx.posterID, ChannelID: channel, XUserID: "2054825907916054528",
		PostURL: scheduleposter.PostURL(fx.posterID), ImageURL: "https://pbs.twimg.com/media/b.jpg?name=orig",
		TextExcerpt: "週間スケジュール", PostedAt: posterAt,
	}}, false)
	require.NoError(t, err)

	fx.revision, err = store.Confirm(t.Context(), fx.posterID, 1, weekStart, weekStart.AddDate(0, 0, 6))
	require.NoError(t, err)

	seed := []struct {
		sql  string
		args []any
	}{
		{
			`UPDATE schedule_posters SET rows_status = 'failed', rows_error = 'unsupported_zone', rows_extracted_at = $2 WHERE id = $1`,
			[]any{fx.posterID, fx.rowsAt},
		},
		{
			`INSERT INTO schedule_poster_rows (poster_id, ordinal, day, start_time, status, source_text, title_ko)
			VALUES ($1, 1, $2, '20:00', 'planned', 'Minecraft', '마인크래프트'), ($1, 2, $2, '23:00', 'planned', 'Talk', '잡담')`,
			[]any{fx.posterID, weekStart},
		},
		{
			`INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, reason, schedule_info, kind, matched_poster_id, matched_rows_at)
			VALUES ($1, $6, $7, repeat('あ', 300), 'matched', '', 0.9, 'change', $11, $12),
			       ($2, $6, $8, '昨日の配信ありがとう', 'matched', '', 0.9, 'change', $11, $13),
			       ($3, $6, $9, 'おはよう', 'not_relevant', '', 0.1, 'other', NULL, NULL),
			       ($4, $6, $10, '今日は20時から', 'unjudged', '', NULL, NULL, NULL, NULL),
			       ($5, $6, $14, '前の週の話', 'relevant', '', 0.9, 'change', NULL, NULL)`,
			[]any{
				fx.matched, fx.stale, fx.unrelated, fx.unjudged, fx.early, channel,
				fx.postedAt[fx.matched], fx.postedAt[fx.stale], fx.postedAt[fx.unrelated], fx.postedAt[fx.unjudged],
				fx.posterID, fx.rowsAt, fx.rowsAt.Add(-time.Hour), fx.postedAt[fx.early],
			},
		},
	}

	for _, step := range seed {
		_, err := pool.Exec(t.Context(), step.sql, step.args...)
		require.NoError(t, err)
	}

	fx.seedChangesAndOtherPosts(t, pool, channel, now)

	return fx
}

func (fx *posterChangesFixture) seedChangesAndOtherPosts(t *testing.T, pool *pgxpool.Pool, channel string, now time.Time) {
	t.Helper()

	_, err := pool.Exec(t.Context(),
		`INSERT INTO schedule_poster_changes (post_id, channel_id, item, kind, reason, slot, day, start_time, status, source_text, title_ko)
		VALUES ($1, $5, 1, 'time_changed', '', 1, $3, '21:00', NULL, '21時から', NULL),
		       ($1, $5, 2, 'rejected', 'past_time', 2, NULL, NULL, NULL, '', NULL),
		       ($1, $5, 3, 'same', '', NULL, $3, '25:00', 'planned', '25時もいつも通り', NULL),
		       ($1, $5, 4, 'added', '', NULL, $4, '', 'off', '明日は休み', '휴방'),
		       ($2, $5, 1, 'cancelled', '', 2, NULL, NULL, 'cancelled', '雑談はなし', NULL)`,
		fx.matched, fx.stale, fx.weekStart, fx.weekStart.AddDate(0, 0, 1), channel)
	require.NoError(t, err)

	fx.judgeFailed, fx.matchFailed, fx.nextWeek = 2119784604752343360, 2119784604752343370, 2119784604752343380
	fx.postedAt[fx.judgeFailed] = now.Add(-45 * time.Minute)
	fx.postedAt[fx.matchFailed] = now.Add(-55 * time.Minute)
	fx.postedAt[fx.nextWeek] = fx.weekStart.AddDate(0, 0, 7).Add(-9 * time.Hour)

	_, err = pool.Exec(t.Context(),
		`INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, reason, schedule_info, kind, matched_poster_id, matched_rows_at)
		VALUES ($1, $4, $5, '配信予定', 'judge_failed', 'blocked', NULL, NULL, NULL, NULL),
		       ($2, $4, $6, '時間変更', 'match_failed', 'invalid_changes', 0.9, 'change', $8, $9),
		       ($3, $4, $7, '来週の話', 'relevant', '', 0.9, 'change', NULL, NULL)`,
		fx.judgeFailed, fx.matchFailed, fx.nextWeek, channel,
		fx.postedAt[fx.judgeFailed], fx.postedAt[fx.matchFailed], fx.postedAt[fx.nextWeek], fx.posterID, fx.rowsAt.Add(-time.Hour))
	require.NoError(t, err)
}

type wantPosterPost struct {
	ID          string             `json:"id"`
	PostURL     string             `json:"postUrl"`
	PostedAt    string             `json:"postedAt"`
	TextExcerpt string             `json:"textExcerpt"`
	Status      string             `json:"status"`
	Reason      string             `json:"reason"`
	Current     bool               `json:"current"`
	Revocable   bool               `json:"revocable"`
	Restorable  bool               `json:"restorable"`
	Changes     []wantPosterChange `json:"changes"`
}

type wantPosterChange struct {
	Item    int     `json:"item"`
	Kind    string  `json:"kind"`
	Reason  string  `json:"reason"`
	Slot    *int    `json:"slot"`
	Day     *string `json:"day"`
	Start   *string `json:"start"`
	Status  string  `json:"status"`
	Text    string  `json:"text"`
	TitleKo string  `json:"titleKo"`
}

func (fx *posterChangesFixture) post(id int64, status string, current, revocable, restorable bool, excerpt string, changes ...wantPosterChange) wantPosterPost {
	return wantPosterPost{
		ID: strconv.FormatInt(id, 10), PostURL: scheduleposter.PostURL(id), PostedAt: fx.postedAt[id].Format(time.RFC3339),
		TextExcerpt: excerpt, Status: status, Current: current, Revocable: revocable, Restorable: restorable,
		Changes: append([]wantPosterChange{}, changes...),
	}
}

func (fx *posterChangesFixture) failedPost(id int64, status, reason string, revocable bool, excerpt string) wantPosterPost {
	return wantPosterPost{
		ID: strconv.FormatInt(id, 10), PostURL: scheduleposter.PostURL(id), PostedAt: fx.postedAt[id].Format(time.RFC3339),
		TextExcerpt: excerpt, Status: status, Reason: reason, Revocable: revocable, Changes: []wantPosterChange{},
	}
}

func (fx *posterChangesFixture) posterPostsJSON(t *testing.T) (before, after string) {
	t.Helper()

	day := fx.weekStart.Format(time.DateOnly)
	matchedChanges := []wantPosterChange{
		{Item: 1, Kind: "time_changed", Slot: new(1), Day: new(day), Start: new("21:00"), Text: "21時から"},
		{Item: 2, Kind: "rejected", Reason: "past_time", Slot: new(2)},
		{Item: 3, Kind: "same", Day: new(day), Start: new("25:00"), Status: "planned", Text: "25時もいつも通り"},
		{Item: 4, Kind: "added", Day: new(fx.weekStart.AddDate(0, 0, 1).Format(time.DateOnly)), Start: new(""), Status: "off", Text: "明日は休み", TitleKo: "휴방"},
	}
	excerpt := strings.Repeat("あ", 280)

	before = fx.posterPostsList(t, fx.post(fx.matched, "matched", true, true, false, excerpt, matchedChanges...), true)
	after = fx.posterPostsList(t, fx.post(fx.matched, "revoked", false, false, true, excerpt), true)

	return before, after
}

func (fx *posterChangesFixture) posterPostsList(t *testing.T, matched wantPosterPost, confirmed bool) string {
	t.Helper()

	return mustJSON(t, map[string]any{"posts": []wantPosterPost{
		fx.post(fx.unjudged, "unjudged", false, false, false, "今日は20時から"),
		fx.failedPost(fx.judgeFailed, "judge_failed", "blocked", false, "配信予定"),
		fx.post(fx.unrelated, "not_relevant", false, false, false, "おはよう"),
		fx.failedPost(fx.matchFailed, "match_failed", "invalid_changes", confirmed, "時間変更"),
		matched,
		fx.post(fx.stale, "matched", false, confirmed, false, "昨日の配信ありがとう"),
	}})
}

func mustJSON(t *testing.T, value any) string {
	t.Helper()

	raw, err := jsonv2.Marshal(value, jsonv2.Deterministic(true))
	require.NoError(t, err)

	return string(raw)
}

const (
	schedulePostersBase  = "/api/holo/schedule-posters"
	schedulePosterRoute  = schedulePostersBase + "/{id}"
	schedulePosterNoSuch = schedulePostersBase + "/1"
	invalidStateResponse = `{"error":"schedule poster state does not allow this change","code":"invalid_state"}`
)

func TestSchedulePosterChangesMatchAdminOpenAPI(t *testing.T) {
	spec := loadAdminOpenAPI(t)
	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	store, err := scheduleposter.NewStore(pool)
	require.NoError(t, err)

	fx := seedPosterChanges(t, pool, store)
	before, after := fx.posterPostsJSON(t)

	const (
		changes = schedulePosterRoute + "/changes"
		revoke  = schedulePosterRoute + "/changes/revoke"
	)

	poster := schedulePostersBase + "/" + strconv.FormatInt(fx.posterID, 10)
	postID := func(id int64) string { return `{"postId":"` + strconv.FormatInt(id, 10) + `"}` }
	revoked := mustJSON(t, map[string]string{"id": strconv.FormatInt(fx.posterID, 10), "postId": strconv.FormatInt(fx.matched, 10)})

	spec.runSteps(t, serve, pool, []schedulePosterStep{
		{http.MethodGet, poster + "/changes", changes, "", http.StatusOK, "", before},
		{http.MethodGet, schedulePosterNoSuch + "/changes", changes, "", http.StatusNotFound, "", ""},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.unrelated), http.StatusConflict, "", invalidStateResponse},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.unjudged), http.StatusConflict, "", invalidStateResponse},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.judgeFailed), http.StatusConflict, "", invalidStateResponse},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.early), http.StatusNotFound, "", ""},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.nextWeek), http.StatusNotFound, "", ""},
		{http.MethodPost, schedulePosterNoSuch + "/changes/revoke", revoke, postID(fx.matched), http.StatusNotFound, "", ""},
		{http.MethodPost, poster + "/changes/revoke", revoke, `{"postId":"0"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/changes/revoke", revoke, `{"postId":"07"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/changes/revoke", revoke, `{"postId":7}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/changes/revoke", revoke, `{}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/changes/revoke", revoke, `{"postId":"` + strconv.FormatInt(fx.matched, 10) + `","note":"x"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.matched), http.StatusOK, "", revoked},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.matched), http.StatusConflict, "", invalidStateResponse},
		{http.MethodGet, poster + "/changes", changes, "", http.StatusOK, "", after},
	})
}

func TestSchedulePosterRestoreMatchesAdminOpenAPI(t *testing.T) {
	spec := loadAdminOpenAPI(t)
	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	store, err := scheduleposter.NewStore(pool)
	require.NoError(t, err)

	fx := seedPosterChanges(t, pool, store)
	_, revokedJSON := fx.posterPostsJSON(t)

	const (
		changes = schedulePosterRoute + "/changes"
		revoke  = schedulePosterRoute + "/changes/revoke"
		restore = schedulePosterRoute + "/changes/restore"
		reject  = schedulePosterRoute + "/reject"
	)

	poster := schedulePostersBase + "/" + strconv.FormatInt(fx.posterID, 10)
	postID := func(id int64) string { return `{"postId":"` + strconv.FormatInt(id, 10) + `"}` }
	done := mustJSON(t, map[string]string{"id": strconv.FormatInt(fx.posterID, 10), "postId": strconv.FormatInt(fx.matched, 10)})
	excerpt := strings.Repeat("あ", 280)
	restored := fx.posterPostsList(t, fx.post(fx.matched, "relevant", false, true, false, excerpt), true)
	rejected := fx.posterPostsList(t, fx.post(fx.matched, "revoked", false, false, false, excerpt), false)

	spec.runSteps(t, serve, pool, []schedulePosterStep{
		{http.MethodPost, poster + "/changes/restore", restore, postID(fx.matched), http.StatusConflict, "", invalidStateResponse},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.matched), http.StatusOK, "", done},
		{http.MethodGet, poster + "/changes", changes, "", http.StatusOK, "", revokedJSON},
		{http.MethodPost, poster + "/changes/restore", restore, postID(fx.stale), http.StatusConflict, "", invalidStateResponse},
		{http.MethodPost, poster + "/changes/restore", restore, postID(fx.unjudged), http.StatusConflict, "", invalidStateResponse},
		{http.MethodPost, poster + "/changes/restore", restore, postID(fx.early), http.StatusNotFound, "", ""},
		{http.MethodPost, poster + "/changes/restore", restore, postID(fx.nextWeek), http.StatusNotFound, "", ""},
		{http.MethodPost, schedulePosterNoSuch + "/changes/restore", restore, postID(fx.matched), http.StatusNotFound, "", ""},
		{http.MethodPost, poster + "/changes/restore", restore, `{"postId":"07"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/changes/restore", restore, `{"postId":7}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/changes/restore", restore, `{"postId":"` + strconv.FormatInt(fx.matched, 10) + `","note":"x"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/changes/restore", restore, postID(fx.matched), http.StatusOK, "", done},
		{http.MethodPost, poster + "/changes/restore", restore, postID(fx.matched), http.StatusConflict, "", invalidStateResponse},
		{http.MethodGet, poster + "/changes", changes, "", http.StatusOK, "", restored},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.matched), http.StatusOK, "", done},
		{http.MethodPost, poster + "/reject", reject, `{"expectedRevision":"` + strconv.FormatInt(fx.revision, 10) + `"}`, http.StatusOK, "", ""},
		{http.MethodPost, poster + "/changes/revoke", revoke, postID(fx.stale), http.StatusConflict, "", invalidStateResponse},
		{http.MethodPost, poster + "/changes/restore", restore, postID(fx.matched), http.StatusConflict, "", invalidStateResponse},
		{http.MethodGet, poster + "/changes", changes, "", http.StatusOK, "", rejected},
	})
}

func TestSchedulePosterPostReasonsMatchAdminOpenAPI(t *testing.T) {
	spec := loadAdminOpenAPI(t)

	var post struct {
		Properties struct {
			Reason struct {
				Enum []string `json:"enum"`
			} `json:"reason"`
		} `json:"properties"`
	}

	require.NoError(t, jsonv2.Unmarshal(spec.Components.Schemas["SchedulePosterPost"], &post))

	reasons := []string{"", "unavailable", "blocked", "bad_answer", "invalid_changes"}
	require.ElementsMatch(t, reasons, post.Properties.Reason.Enum)

	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	store, err := scheduleposter.NewStore(pool)
	require.NoError(t, err)

	fx := seedPosterChanges(t, pool, store)
	poster := schedulePostersBase + "/" + strconv.FormatInt(fx.posterID, 10)

	for _, reason := range reasons[1:] {
		_, err := pool.Exec(t.Context(), `UPDATE schedule_poster_posts SET reason = $1 WHERE status IN ('judge_failed', 'match_failed')`, reason)
		require.NoError(t, err)

		spec.runSteps(t, serve, pool, []schedulePosterStep{
			{http.MethodGet, poster + "/changes", schedulePosterRoute + "/changes", "", http.StatusOK, "", ""},
		})
	}
}

func TestSchedulePosterChangesAtCapacityMatchAdminOpenAPI(t *testing.T) {
	spec := loadAdminOpenAPI(t)
	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	store, err := scheduleposter.NewStore(pool)
	require.NoError(t, err)

	fx := seedPosterChanges(t, pool, store)

	_, err = pool.Exec(t.Context(), `INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, schedule_info, kind)
		SELECT 3000000000000000000 + g, p.channel_id, p.posted_at + g * interval '1 second', '予定',
		       CASE WHEN g <= 200 THEN 'relevant' ELSE 'not_relevant' END, 0.9, 'change'
		FROM schedule_posters p, generate_series(1, 250) AS g
		WHERE p.id = $1`, fx.posterID)
	require.NoError(t, err)

	path := schedulePostersBase + "/" + strconv.FormatInt(fx.posterID, 10) + "/changes"
	rec := serve(http.MethodGet, path, "")
	require.Equal(t, http.StatusOK, rec.Code, rec.Body.String())
	spec.assertResponse(t, http.MethodGet, schedulePosterRoute+"/changes", rec)

	var got struct {
		Posts []struct {
			Status string `json:"status"`
		} `json:"posts"`
	}

	require.NoError(t, jsonv2.Unmarshal(rec.Body.Bytes(), &got))

	actionable := 0

	for _, post := range got.Posts {
		if slices.Contains([]string{"relevant", "matched", "match_failed", "revoked"}, post.Status) {
			actionable++
		}
	}

	require.Equal(t, 200, actionable)
	require.Len(t, got.Posts, 250)
}

func TestSchedulePosterRowsMatchAdminOpenAPI(t *testing.T) {
	spec := loadAdminOpenAPI(t)
	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	store, err := scheduleposter.NewStore(pool)
	require.NoError(t, err)

	fx := seedPosterChanges(t, pool, store)
	fx.seedSlotDetails(t, pool)

	const rows = schedulePosterRoute + "/rows"

	poster := schedulePostersBase + "/" + strconv.FormatInt(fx.posterID, 10)
	revision := `{"expectedRevision":"` + strconv.FormatInt(fx.revision, 10) + `"}`
	queued := mustJSON(t, map[string]string{"id": strconv.FormatInt(fx.posterID, 10), "revision": strconv.FormatInt(fx.revision, 10)})

	requirePosterRows(t, serve, poster, "failed", "unsupported_zone", fx.rowsAt, 2)
	fx.requireSlots(t, serve, poster)

	spec.runSteps(t, serve, pool, []schedulePosterStep{
		{http.MethodGet, poster, schedulePosterRoute, "", http.StatusOK, "", ""},
		{http.MethodGet, poster + "/rows", rows, "", http.StatusOK, "", ""},
		{http.MethodGet, schedulePosterNoSuch + "/rows", rows, "", http.StatusNotFound, "", ""},
		{http.MethodGet, schedulePostersBase + "/07/rows", rows, "", http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/rows", rows, `{"expectedRevision":"x"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, poster + "/rows", rows, `{"expectedRevision":"1","note":"x"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, schedulePosterNoSuch + "/rows", rows, `{"expectedRevision":"1"}`, http.StatusNotFound, "", ""},
		{
			http.MethodPost, poster + "/rows", rows, `{"expectedRevision":"` + strconv.FormatInt(fx.revision+1, 10) + `"}`,
			http.StatusConflict, "", `{"error":"schedule poster changed; refresh before retrying","code":"revision_conflict"}`,
		},
		{http.MethodPost, poster + "/rows", rows, revision, http.StatusOK, "", queued},
		{http.MethodPost, poster + "/rows", rows, revision, http.StatusConflict, "", invalidStateResponse},
		{http.MethodGet, schedulePostersBase + "?status=confirmed", schedulePostersBase, "", http.StatusOK, "", ""},
	})

	requirePosterRows(t, serve, poster, "pending", "", fx.rowsAt, 2)
	fx.requireSlots(t, serve, poster)
}

func (fx *posterChangesFixture) seedSlotDetails(t *testing.T, pool *pgxpool.Pool) {
	t.Helper()

	fx.movedOut = 2119784604752343390
	fx.postedAt[fx.movedOut] = fx.rowsAt.Add(55 * time.Minute)
	fx.changesAt = fx.rowsAt.Add(80 * time.Minute)

	seed := []struct {
		sql  string
		args []any
	}{
		{
			`UPDATE schedule_poster_rows
			SET end_time = '24:30', with_ko = '{"쿠로가네 노에루"}', place_ko = '공식 채널', tags_ko = '{"콜라보"}', note_ko = '노래 포함',
			    doubt_ko = '장소가 흐림', warnings = '{"E1 날짜: 요일과 날짜가 다릅니다"}'
			WHERE poster_id = $1 AND ordinal = 2`,
			[]any{fx.posterID},
		},
		{
			`INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, reason, schedule_info, kind, matched_poster_id, matched_rows_at)
			SELECT $2, channel_id, $3, '雑談は来週に', 'matched', '', 0.9, 'change', id, rows_extracted_at FROM schedule_posters WHERE id = $1`,
			[]any{fx.posterID, fx.movedOut, fx.postedAt[fx.movedOut]},
		},
		{
			`INSERT INTO schedule_poster_changes (post_id, channel_id, item, kind, slot, day, source_text)
			SELECT $2, channel_id, 1, 'moved_out', 2, $3::date, '雑談は来週に' FROM schedule_posters WHERE id = $1`,
			[]any{fx.posterID, fx.movedOut, fx.weekStart.AddDate(0, 0, 8)},
		},
		{`UPDATE schedule_poster_changes SET created_at = $1`, []any{fx.changesAt}},
	}

	for _, step := range seed {
		_, err := pool.Exec(t.Context(), step.sql, step.args...)
		require.NoError(t, err)
	}
}

type gotPosterSlot struct {
	Number      int      `json:"number"`
	Ordinal     *int     `json:"ordinal"`
	AddedPostID *string  `json:"addedPostId"`
	Day         string   `json:"day"`
	Start       string   `json:"start"`
	End         string   `json:"end"`
	Status      string   `json:"status"`
	TitleKo     string   `json:"titleKo"`
	WithKo      []string `json:"withKo"`
	PlaceKo     string   `json:"placeKo"`
	TagsKo      []string `json:"tagsKo"`
	NoteKo      string   `json:"noteKo"`
	DoubtKo     string   `json:"doubtKo"`
	Warnings    []string `json:"warnings"`
	TimeChanged bool     `json:"timeChanged"`
	OrigDay     *string  `json:"origDay"`
	OrigStart   *string  `json:"origStart"`
	MovedTo     *string  `json:"movedTo"`
	Steps       []struct {
		PostID string `json:"postId"`
		Item   int    `json:"item"`
		Kind   string `json:"kind"`
	} `json:"steps"`
}

func (fx *posterChangesFixture) requireSlots(t *testing.T, serve adminTestServe, poster string) {
	t.Helper()

	rec := serve(http.MethodGet, poster+"/rows", "")
	require.Equal(t, http.StatusOK, rec.Code, rec.Body.String())

	var got struct {
		ID              string          `json:"id"`
		RowsExtractedAt *string         `json:"rowsExtractedAt"`
		PublishStart    *string         `json:"publishStart"`
		PublishEnd      *string         `json:"publishEnd"`
		PublishedToday  bool            `json:"publishedToday"`
		TodayPosterID   *string         `json:"todayPosterId"`
		UpdatedAt       *string         `json:"updatedAt"`
		Slots           []gotPosterSlot `json:"slots"`
	}

	require.NoError(t, jsonv2.Unmarshal(rec.Body.Bytes(), &got))

	id := strconv.FormatInt(fx.posterID, 10)
	matched := strconv.FormatInt(fx.matched, 10)
	day := fx.weekStart.Format(time.DateOnly)

	require.Equal(t, id, got.ID)
	require.Equal(t, new(fx.rowsAt.Format(time.RFC3339)), got.RowsExtractedAt)
	require.Equal(t, new(day), got.PublishStart)
	require.Equal(t, new(fx.weekStart.AddDate(0, 0, 6).Format(time.DateOnly)), got.PublishEnd)
	require.Equal(t, new(fx.changesAt.Format(time.RFC3339)), got.UpdatedAt, "갱신 시각은 반영한 변경의 가장 늦은 기록 시각이다")
	require.True(t, got.PublishedToday)
	require.Equal(t, new(id), got.TodayPosterID)
	require.Len(t, got.Slots, 3)

	moved, kept, added := got.Slots[0], got.Slots[1], got.Slots[2]

	require.Equal(t, new(1), moved.Ordinal)
	require.Equal(t, "21:00", moved.Start)
	require.True(t, moved.TimeChanged)
	require.Equal(t, new(day), moved.OrigDay)
	require.Equal(t, new("20:00"), moved.OrigStart)
	require.Len(t, moved.Steps, 1)
	require.Equal(t, matched, moved.Steps[0].PostID)
	require.Equal(t, "time_changed", moved.Steps[0].Kind)

	require.Empty(t, moved.End, "시각을 바꾸면 끝 시각을 지운다")
	require.Empty(t, moved.DoubtKo)
	require.Empty(t, moved.Warnings)
	require.Nil(t, moved.MovedTo)

	fx.requireMovedOutSlot(t, kept)

	require.Equal(t, 3, added.Number)
	require.Nil(t, added.Ordinal)
	require.Equal(t, new(matched), added.AddedPostID)
	require.Equal(t, fx.weekStart.AddDate(0, 0, 1).Format(time.DateOnly), added.Day)
	require.Equal(t, "off", added.Status)
	require.Equal(t, "휴방", added.TitleKo)
	require.Nil(t, added.OrigDay)
	require.Nil(t, added.OrigStart)
	require.Len(t, added.Steps, 1)
	require.Equal(t, 4, added.Steps[0].Item)
}

func (fx *posterChangesFixture) requireMovedOutSlot(t *testing.T, slot gotPosterSlot) {
	t.Helper()

	require.Equal(t, "23:00", slot.Start)
	require.Equal(t, "24:30", slot.End)
	require.False(t, slot.TimeChanged)
	require.Equal(t, string(scheduleposter.RowCancelled), slot.Status)
	require.Equal(t, new(fx.weekStart.AddDate(0, 0, 8).Format(time.DateOnly)), slot.MovedTo)
	require.Equal(t, "잡담", slot.TitleKo)
	require.Equal(t, []string{"쿠로가네 노에루"}, slot.WithKo)
	require.Equal(t, "공식 채널", slot.PlaceKo)
	require.Equal(t, []string{"콜라보"}, slot.TagsKo)
	require.Equal(t, "노래 포함", slot.NoteKo)
	require.Equal(t, "장소가 흐림", slot.DoubtKo)
	require.Equal(t, []string{"E1 날짜: 요일과 날짜가 다릅니다"}, slot.Warnings)
	require.Len(t, slot.Steps, 1)
	require.Equal(t, strconv.FormatInt(fx.movedOut, 10), slot.Steps[0].PostID)
	require.Equal(t, string(scheduleposter.ChangeMovedOut), slot.Steps[0].Kind)
}

func requirePosterRows(t *testing.T, serve adminTestServe, path, status, rowsError string, extractedAt time.Time, count int) {
	t.Helper()

	rec := serve(http.MethodGet, path, "")
	require.Equal(t, http.StatusOK, rec.Code, rec.Body.String())

	var got struct {
		RowsStatus      string  `json:"rowsStatus"`
		RowsError       string  `json:"rowsError"`
		RowsExtractedAt *string `json:"rowsExtractedAt"`
		RowsCount       int     `json:"rowsCount"`
	}

	require.NoError(t, jsonv2.Unmarshal(rec.Body.Bytes(), &got))
	require.Equal(t, status, got.RowsStatus)
	require.Equal(t, rowsError, got.RowsError)
	require.Equal(t, new(extractedAt.Format(time.RFC3339)), got.RowsExtractedAt)
	require.Equal(t, count, got.RowsCount)
}

func TestSchedulePosterUploadMatchesAdminOpenAPI(t *testing.T) {
	spec := loadAdminOpenAPI(t)
	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	const (
		uploads   = "/api/holo/schedule-posters/uploads"
		base      = "/api/holo/schedule-posters"
		itemRoute = base + "/{id}"
		channel   = "UCROQtXcp2loQEmvpe5rhJzQ"
		postURL   = "https://www.youtube.com/live/2e5j7Ni80As?t=8410"
	)

	upload := func(channelID, url, image string) string {
		return fmt.Sprintf(`{"channelId":%q,"postUrl":%q,"image":%q}`, channelID, url, image)
	}

	png := base64.StdEncoding.EncodeToString([]byte("\x89PNG\r\n\x1a\nmanual poster"))
	text := base64.StdEncoding.EncodeToString([]byte("\x89PNG\r\n\x1a\ntext source"))
	tooLarge := strings.Repeat("A", 1_000_004)

	largest := make([]byte, 750_000)
	copy(largest, "\x89PNG\r\n\x1a\n")

	escaped := strings.Repeat(`\ud83d\ude00`, 2048)
	full := `{"channelId":"` + channel + `","postUrl":"` + escaped + `","image":"` + base64.StdEncoding.EncodeToString(largest) + `"}`

	require.Greater(t, len(full), 1_000_000+12*2048)

	accepted := serve(http.MethodPost, uploads, full)
	require.Equal(t, http.StatusOK, accepted.Code, accepted.Body.String())

	spec.runSteps(t, serve, pool, []schedulePosterStep{
		{http.MethodPost, uploads, uploads, `{"channelId":"` + channel + `","postUrl":"` + postURL + `"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, postURL, "abc"), http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, postURL, tooLarge), http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, "", png), http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, " ", png), http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, " 소피아 방송", png), http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, "소피아 방송 ", png), http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, "소피아\n방송", png), http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, `{"channelId":"` + channel + `","postUrl":"소피아\u007f방송","image":"` + png + `"}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, strings.Repeat("가", 2049), png), http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, "소피아 방송 2:20:10", png), http.StatusOK, "", ""},
		{http.MethodPost, uploads, uploads, upload(channel, strings.Repeat("가", 2048), text), http.StatusOK, "", ""},
		{http.MethodPost, uploads, uploads, upload("UC1", postURL, png), http.StatusBadRequest, "", ""},
		{http.MethodPost, uploads, uploads, `{"channelId":"` + channel + `","postUrl":"` + postURL + `","image":"` + png + `","note":"x"}`, http.StatusBadRequest, "", ""},
		{
			http.MethodPost, uploads, uploads, upload("UCaaaaaaaaaaaaaaaaaaaaaa", postURL, png), http.StatusConflict, "",
			`{"error":"schedule poster member not found","code":"unknown_member"}`,
		},
		{
			http.MethodPost, uploads, uploads, upload(channel, postURL, base64.StdEncoding.EncodeToString([]byte("<html>"))), http.StatusConflict, "",
			`{"error":"schedule poster image must be JPEG, PNG or WebP","code":"unsupported_image"}`,
		},
	})
}

func TestSchedulePosterUploadHandsOverAMatchingPoster(t *testing.T) {
	spec := loadAdminOpenAPI(t)
	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	const (
		uploads   = "/api/holo/schedule-posters/uploads"
		base      = "/api/holo/schedule-posters"
		itemRoute = base + "/{id}"
		channel   = "UCROQtXcp2loQEmvpe5rhJzQ"
		postURL   = "https://www.youtube.com/live/2e5j7Ni80As?t=8410"
	)

	png := base64.StdEncoding.EncodeToString([]byte("\x89PNG\r\n\x1a\nmanual poster"))
	body := fmt.Sprintf(`{"channelId":%q,"postUrl":%q,"image":%q}`, channel, postURL, png)

	var first struct {
		ID      string `json:"id"`
		Created bool   `json:"created"`
	}

	created := serve(http.MethodPost, uploads, body)
	require.Equal(t, http.StatusOK, created.Code, created.Body.String())
	spec.assertRequest(t, http.MethodPost, uploads, body, true)
	spec.assertResponse(t, http.MethodPost, uploads, created)
	require.NoError(t, jsonv2.Unmarshal(created.Body.Bytes(), &first))
	require.True(t, first.Created)

	poster := base + "/" + first.ID

	spec.runSteps(t, serve, pool, []schedulePosterStep{
		{http.MethodPost, uploads, uploads, body, http.StatusOK, "", `{"id":"` + first.ID + `","created":false}`},
		{http.MethodGet, base + "?status=pending_review", base, "", http.StatusOK, "", ""},
		{http.MethodGet, poster, itemRoute, "", http.StatusOK, "", ""},
		{http.MethodGet, poster + "/image", itemRoute + "/image", "", http.StatusOK, "", ""},
	})

	detail := serve(http.MethodGet, poster, "")

	var got struct {
		ChannelID    string `json:"channelId"`
		PostURL      string `json:"postUrl"`
		ImageURL     string `json:"imageUrl"`
		ReviewStatus string `json:"reviewStatus"`
	}

	require.NoError(t, jsonv2.Unmarshal(detail.Body.Bytes(), &got))
	require.Equal(t, channel, got.ChannelID)
	require.Equal(t, postURL, got.PostURL)
	require.Empty(t, got.ImageURL)
	require.Equal(t, "pending_review", got.ReviewStatus)
}

func TestSchedulePosterCollectMatchesAdminOpenAPI(t *testing.T) {
	spec := loadAdminOpenAPI(t)
	serve, _, pool := newAdminTestRouter(t, &recordingIrisRooms{})

	const collect = "/api/holo/schedule-posters/collect"

	spec.runSteps(t, serve, pool, []schedulePosterStep{
		{http.MethodPost, collect, collect, `{"now":true}`, http.StatusBadRequest, "", ""},
		{http.MethodPost, collect, collect, `null`, http.StatusBadRequest, "", ""},
		{http.MethodPost, collect, collect, `{}`, http.StatusOK, "", `{"queued":true}`},
		{http.MethodPost, collect, collect, `{}`, http.StatusOK, "", `{"queued":false}`},
	})
}
