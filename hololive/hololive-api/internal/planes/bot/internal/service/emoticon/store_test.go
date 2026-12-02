package emoticon

import (
	jsonv2 "encoding/json/v2"
	"errors"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"
)

var minimalJPEGBytes = []byte{0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 'J', 'F', 'I', 'F', 0x00, 0x01, 0xff, 0xd9}

func writeTestPack(t *testing.T, baseDir, pack string, manifest Manifest, files map[string][]byte) string {
	t.Helper()

	packDir := filepath.Join(baseDir, pack)
	if err := os.MkdirAll(packDir, 0o750); err != nil {
		t.Fatalf("mkdir pack dir: %v", err)
	}

	for rel, content := range files {
		full := filepath.Join(packDir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o750); err != nil {
			t.Fatalf("mkdir image dir: %v", err)
		}

		if err := os.WriteFile(full, content, 0o600); err != nil {
			t.Fatalf("write image %s: %v", rel, err)
		}
	}

	raw, err := jsonv2.Marshal(manifest)
	if err != nil {
		t.Fatalf("marshal manifest: %v", err)
	}

	manifestPath := filepath.Join(packDir, manifestFileName)
	if err := os.WriteFile(manifestPath, raw, 0o600); err != nil {
		t.Fatalf("write manifest: %v", err)
	}

	return manifestPath
}

func sampleManifest() Manifest {
	return Manifest{
		Version: 1,
		Pack:    PackPackcon,
		Command: "팩콘",
		Categories: []CategorySpec{
			{Name: "욕설", Aliases: []string{"욕"}, Description: "욕설 계열"},
			{Name: "협박", Description: "협박 계열"},
		},
		Items: []ItemSpec{
			{Key: "썰스", Category: "욕설", File: "images/001.jpg", Text: "미친 시알애스"},
			{Key: "썰스", Category: "욕설", File: "images/002.jpg", Text: "미친 시알애스"},
			{Key: "vb", Category: "욕설", File: "images/003.jpg", Text: "미친 VB충"},
			{Key: "죽어", Category: "협박", File: "images/004.jpg", Text: "죽어"},
		},
	}
}

func sampleFiles() map[string][]byte {
	return map[string][]byte{
		"images/001.jpg": append(append([]byte{}, minimalJPEGBytes...), 1),
		"images/002.jpg": append(append([]byte{}, minimalJPEGBytes...), 2),
		"images/003.jpg": append(append([]byte{}, minimalJPEGBytes...), 3),
		"images/004.jpg": append(append([]byte{}, minimalJPEGBytes...), 4),
	}
}

func TestStoreSelectAndAvoidsImmediateRepeat(t *testing.T) {
	baseDir := t.TempDir()
	writeTestPack(t, baseDir, PackPackcon, sampleManifest(), sampleFiles())

	store := NewStore(baseDir)

	store.randInt = func(int) int { return 0 }

	first, err := store.Select(t.Context(), PackPackcon, "room-1", "썰스")
	if err != nil {
		t.Fatalf("Select(썰스) #1 error = %v", err)
	}

	second, err := store.Select(t.Context(), PackPackcon, "room-1", "썰스")
	if err != nil {
		t.Fatalf("Select(썰스) #2 error = %v", err)
	}

	if first.File == second.File {
		t.Fatalf("expected non-repeating selection for multi-image key, got %q twice", first.File)
	}

	if first.ContentType != "image/jpeg" || len(first.Data) == 0 {
		t.Fatalf("unexpected image metadata: content_type=%q len=%d", first.ContentType, len(first.Data))
	}

	byAlias, err := store.Select(t.Context(), PackPackcon, "room-1", "욕")
	if err != nil {
		t.Fatalf("Select(욕) error = %v", err)
	}

	if byAlias.Category != "욕설" {
		t.Fatalf("Select(욕) category = %q, want 욕설", byAlias.Category)
	}

	byCase, err := store.Select(t.Context(), PackPackcon, "room-1", "VB")
	if err != nil {
		t.Fatalf("Select(VB) error = %v", err)
	}

	if byCase.Key != "vb" || byCase.File != "images/003.jpg" {
		t.Fatalf("Select(VB) = (%q, %q), want (vb, images/003.jpg)", byCase.Key, byCase.File)
	}

	byAny, err := store.Select(t.Context(), PackPackcon, "room-1", "")
	if err != nil {
		t.Fatalf("Select(empty) error = %v", err)
	}

	if byAny.Pack != PackPackcon || len(byAny.Data) == 0 {
		t.Fatalf("Select(empty) returned empty image: %+v", byAny)
	}
}

func TestStoreCatalogAndCategoryKeys(t *testing.T) {
	baseDir := t.TempDir()
	writeTestPack(t, baseDir, PackPackcon, sampleManifest(), sampleFiles())

	store := NewStore(baseDir)

	summary, err := store.Catalog(t.Context(), PackPackcon)
	if err != nil {
		t.Fatalf("Catalog() error = %v", err)
	}

	if summary.TotalCount != 4 || summary.KeyCount != 3 || len(summary.Categories) != 2 {
		t.Fatalf("unexpected catalog summary: %+v", summary)
	}

	cat, found, err := store.CategoryKeys(t.Context(), PackPackcon, "욕")
	if err != nil {
		t.Fatalf("CategoryKeys(욕) error = %v", err)
	}

	if !found || cat.Name != "욕설" || cat.ImageCount != 3 || len(cat.Keys) != 2 {
		t.Fatalf("unexpected category keys: found=%v cat=%+v", found, cat)
	}

	if cat.Keys[0].Key != "썰스" || cat.Keys[0].Count != 2 {
		t.Fatalf("unexpected first key summary: %+v", cat.Keys[0])
	}
}

func TestStoreErrorsAndPathTraversalRejection(t *testing.T) {
	baseDir := t.TempDir()
	store := NewStore(baseDir)

	if _, err := store.Select(t.Context(), PackPackcon, "room-1", ""); !errors.Is(err, ErrPackNotFound) {
		t.Fatalf("missing pack error = %v, want ErrPackNotFound", err)
	}

	if _, err := store.Select(t.Context(), "../escape", "room-1", ""); !errors.Is(err, ErrPackNotFound) {
		t.Fatalf("invalid pack name error = %v, want ErrPackNotFound", err)
	}

	badManifest := sampleManifest()

	badManifest.Items = []ItemSpec{{Key: "탈출", Category: "욕설", File: "../secret.jpg"}}
	writeTestPack(t, baseDir, "badpack", badManifest, nil)

	if _, err := store.Select(t.Context(), "badpack", "room-1", "탈출"); !errors.Is(err, ErrInvalidManifest) {
		t.Fatalf("traversal manifest error = %v, want ErrInvalidManifest", err)
	}

	writeTestPack(t, baseDir, PackPackcon, sampleManifest(), sampleFiles())

	if _, err := store.Select(t.Context(), PackPackcon, "room-1", "없는키"); !errors.Is(err, ErrNotFound) {
		t.Fatalf("unknown key error = %v, want ErrNotFound", err)
	}
}

func TestStoreReloadsWhenManifestChanges(t *testing.T) {
	baseDir := t.TempDir()
	manifestPath := writeTestPack(t, baseDir, PackPackcon, sampleManifest(), sampleFiles())

	store := NewStore(baseDir)

	if _, err := store.Select(t.Context(), PackPackcon, "room-1", "신규"); !errors.Is(err, ErrNotFound) {
		t.Fatalf("before reload error = %v, want ErrNotFound", err)
	}

	updated := sampleManifest()

	updated.Items = append(updated.Items, ItemSpec{Key: "신규", Category: "협박", File: "images/004.jpg"})

	raw, err := jsonv2.Marshal(updated)
	if err != nil {
		t.Fatalf("marshal updated manifest: %v", err)
	}

	if writeErr := os.WriteFile(manifestPath, raw, 0o600); writeErr != nil {
		t.Fatalf("overwrite manifest: %v", writeErr)
	}

	future := time.Now().Add(2 * time.Second)
	if chErr := os.Chtimes(manifestPath, future, future); chErr != nil {
		t.Fatalf("chtimes manifest: %v", chErr)
	}

	got, err := store.Select(t.Context(), PackPackcon, "room-1", "신규")
	if err != nil {
		t.Fatalf("after reload Select(신규) error = %v", err)
	}

	if got.Key != "신규" {
		t.Fatalf("after reload key = %q, want 신규", got.Key)
	}
}

func TestStoreConcurrentAccess(t *testing.T) {
	baseDir := t.TempDir()
	writeTestPack(t, baseDir, PackPackcon, sampleManifest(), sampleFiles())

	store := NewStore(baseDir)

	var wg sync.WaitGroup

	errCh := make(chan error, 16)

	for i := range 8 {
		wg.Go(func() {
			room := "room-race"
			query := ""

			if i%2 == 0 {
				query = "썰스"
			}

			for range 20 {
				if _, err := store.Select(t.Context(), PackPackcon, room, query); err != nil {
					errCh <- err

					return
				}

				if _, err := store.Catalog(t.Context(), PackPackcon); err != nil {
					errCh <- err

					return
				}
			}
		})
	}

	wg.Wait()
	close(errCh)

	for err := range errCh {
		t.Fatalf("concurrent store access failed: %v", err)
	}
}

func TestStoreLoadsLocalPackconDataWhenPresent(t *testing.T) {
	repoEmoticonDir := filepath.Clean(filepath.Join("..", "..", "..", "..", "..", "..", "..", "..", "data", "emoticons"))
	if _, err := os.Stat(filepath.Join(repoEmoticonDir, PackPackcon, manifestFileName)); errors.Is(err, os.ErrNotExist) {
		t.Skip("local runtime packcon data is not provisioned")
	}

	store := NewStore(repoEmoticonDir)

	summary, err := store.Catalog(t.Context(), PackPackcon)
	if err != nil {
		t.Fatalf("Catalog(packcon) error = %v", err)
	}

	if summary.TotalCount != 127 || summary.KeyCount != 112 || len(summary.Categories) != 9 {
		t.Fatalf("unexpected packcon counts: total=%d keys=%d categories=%d", summary.TotalCount, summary.KeyCount, len(summary.Categories))
	}

	for _, query := range []string{"", "욕", "회사", "요시", "썰스", "죽어", "거지", "?"} {
		img, err := store.Select(t.Context(), PackPackcon, "room-test", query)
		if err != nil {
			t.Fatalf("Select(%q) error = %v", query, err)
		}

		if (img.ContentType != "image/jpeg" && img.ContentType != "image/png") || len(img.Data) == 0 {
			t.Fatalf("Select(%q) returned invalid image: ct=%q len=%d", query, img.ContentType, len(img.Data))
		}
	}

	for _, query := range []string{"킥킥", "일찍", "엄마", "법규", "여우", "어머니", "도치"} {
		img, err := store.Select(t.Context(), PackPackcon, "room-test", query)
		if err != nil {
			t.Fatalf("Select(%q) error = %v", query, err)
		}

		if img.ContentType != "image/png" || len(img.Data) == 0 {
			t.Fatalf("Select(%q) returned invalid png: ct=%q len=%d", query, img.ContentType, len(img.Data))
		}
	}
}
