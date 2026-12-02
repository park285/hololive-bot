package emoticon

import (
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"
)

func compileManifest(root *os.Root, packDir string, manifest *Manifest, modTime time.Time, size int64) (*loadedPack, error) {
	if manifest == nil || manifest.Version != 1 {
		return nil, fmt.Errorf("%w: unsupported version", ErrInvalidManifest)
	}

	command := strings.TrimSpace(manifest.Command)
	if command == "" {
		return nil, fmt.Errorf("%w: command is required", ErrInvalidManifest)
	}

	if len(manifest.Items) == 0 {
		return nil, fmt.Errorf("%w: items must not be empty", ErrInvalidManifest)
	}

	catOrder, catSpecs, catByToken, err := indexCategories(manifest.Categories)
	if err != nil {
		return nil, err
	}

	indexed, err := indexItems(root, manifest.Items, catByToken, catSpecs)
	if err != nil {
		return nil, err
	}

	categories, summaryByCat := assembleCategorySummaries(catOrder, catSpecs, indexed)

	return &loadedPack{
		dir:          packDir,
		modTime:      modTime,
		size:         size,
		command:      command,
		categories:   categories,
		items:        indexed.items,
		catByToken:   catByToken,
		itemsByCat:   indexed.itemsByCat,
		itemsByKey:   indexed.itemsByKey,
		summaryByCat: summaryByCat,
	}, nil
}

func indexCategories(specs []CategorySpec) ([]string, map[string]CategorySpec, map[string]string, error) {
	order := make([]string, 0, len(specs))
	byName := make(map[string]CategorySpec, len(specs))
	byToken := make(map[string]string, len(specs))

	for _, spec := range specs {
		name := strings.TrimSpace(spec.Name)
		normName := normalizeToken(name)

		if normName == "" || IsReservedToken(normName) {
			return nil, nil, nil, fmt.Errorf("%w: invalid category name %q", ErrInvalidManifest, spec.Name)
		}

		if _, exists := byToken[normName]; exists {
			return nil, nil, nil, fmt.Errorf("%w: duplicate category token %q", ErrInvalidManifest, name)
		}

		cleanAliases := make([]string, 0, len(spec.Aliases))
		for _, alias := range spec.Aliases {
			trimmed := strings.TrimSpace(alias)
			normAlias := normalizeToken(trimmed)

			if normAlias == "" || IsReservedToken(normAlias) {
				return nil, nil, nil, fmt.Errorf("%w: invalid category alias %q", ErrInvalidManifest, alias)
			}

			if _, exists := byToken[normAlias]; exists {
				return nil, nil, nil, fmt.Errorf("%w: duplicate category alias %q", ErrInvalidManifest, alias)
			}

			byToken[normAlias] = name

			cleanAliases = append(cleanAliases, trimmed)
		}

		byToken[normName] = name
		byName[name] = CategorySpec{
			Name:        name,
			Aliases:     cleanAliases,
			Description: strings.TrimSpace(spec.Description),
		}
		order = append(order, name)
	}

	return order, byName, byToken, nil
}

type indexedItems struct {
	items          []ItemSpec
	itemsByCat     map[string][]ItemSpec
	itemsByKey     map[string][]ItemSpec
	keyOrderByCat  map[string][]string
	keyCountsByCat map[string]map[string]int
}

func indexItems(
	root *os.Root,
	rawItems []ItemSpec,
	catByToken map[string]string,
	catSpecs map[string]CategorySpec,
) (indexedItems, error) {
	result := indexedItems{
		items:          make([]ItemSpec, 0, len(rawItems)),
		itemsByCat:     make(map[string][]ItemSpec, len(catSpecs)),
		itemsByKey:     make(map[string][]ItemSpec, len(rawItems)),
		keyOrderByCat:  make(map[string][]string, len(catSpecs)),
		keyCountsByCat: make(map[string]map[string]int, len(catSpecs)),
	}

	keyOwnerCat := make(map[string]string, len(rawItems))

	for idx, raw := range rawItems {
		item, normKey, itemErr := validateItem(root, raw, catByToken, catSpecs)
		if itemErr != nil {
			return indexedItems{}, fmt.Errorf("%w: item[%d]: %w", ErrInvalidManifest, idx, itemErr)
		}

		if owner, exists := keyOwnerCat[normKey]; exists && owner != item.Category {
			return indexedItems{}, fmt.Errorf("%w: key %q spans categories %q and %q", ErrInvalidManifest, item.Key, owner, item.Category)
		}

		keyOwnerCat[normKey] = item.Category
		result.items = append(result.items, item)
		result.itemsByCat[item.Category] = append(result.itemsByCat[item.Category], item)
		result.itemsByKey[normKey] = append(result.itemsByKey[normKey], item)

		counts, ok := result.keyCountsByCat[item.Category]
		if !ok {
			counts = make(map[string]int)
			result.keyCountsByCat[item.Category] = counts
		}

		if counts[item.Key] == 0 {
			result.keyOrderByCat[item.Category] = append(result.keyOrderByCat[item.Category], item.Key)
		}

		counts[item.Key]++
	}

	return result, nil
}

func validateItem(root *os.Root, raw ItemSpec, catByToken map[string]string, catSpecs map[string]CategorySpec) (ItemSpec, string, error) {
	key := strings.TrimSpace(raw.Key)
	normKey := normalizeToken(key)

	if normKey == "" || IsReservedToken(normKey) {
		return ItemSpec{}, "", fmt.Errorf("invalid key %q", raw.Key)
	}

	if _, collides := catByToken[normKey]; collides {
		return ItemSpec{}, "", fmt.Errorf("key %q collides with category", raw.Key)
	}

	category := strings.TrimSpace(raw.Category)
	if _, ok := catSpecs[category]; !ok {
		return ItemSpec{}, "", fmt.Errorf("unknown category %q", raw.Category)
	}

	relFile := filepath.ToSlash(filepath.Clean(strings.TrimSpace(raw.File)))
	if relFile == "" || relFile == "." || !filepath.IsLocal(relFile) {
		return ItemSpec{}, "", fmt.Errorf("invalid file path %q", raw.File)
	}

	info, err := root.Stat(relFile)
	if err != nil {
		return ItemSpec{}, "", fmt.Errorf("stat file %q: %w", relFile, err)
	}

	if !info.Mode().IsRegular() || info.Size() <= 0 || info.Size() > maxImageBytes {
		return ItemSpec{}, "", fmt.Errorf("invalid file %q", relFile)
	}

	return ItemSpec{
		Key:      key,
		Category: category,
		File:     relFile,
		Text:     strings.TrimSpace(raw.Text),
	}, normKey, nil
}

func assembleCategorySummaries(
	catOrder []string,
	catSpecs map[string]CategorySpec,
	indexed indexedItems,
) ([]CategorySummary, map[string]CategorySummary) {
	summaries := make([]CategorySummary, 0, len(catOrder))
	summaryByCat := make(map[string]CategorySummary, len(catOrder))

	for _, name := range catOrder {
		spec := catSpecs[name]
		keyOrder := indexed.keyOrderByCat[name]
		counts := indexed.keyCountsByCat[name]

		keys := make([]KeySummary, 0, len(keyOrder))
		for _, key := range keyOrder {
			keys = append(keys, KeySummary{Key: key, Count: counts[key]})
		}

		summary := CategorySummary{
			Name:        name,
			Aliases:     slices.Clone(spec.Aliases),
			Description: spec.Description,
			ImageCount:  len(indexed.itemsByCat[name]),
			Keys:        keys,
		}

		summaries = append(summaries, summary)
		summaryByCat[name] = summary
	}

	return summaries, summaryByCat
}

func buildCatalogSummary(pack string, loaded *loadedPack) CatalogSummary {
	categories := make([]CategorySummary, 0, len(loaded.categories))
	for _, cat := range loaded.categories {
		categories = append(categories, cloneCategorySummary(cat))
	}

	return CatalogSummary{
		Pack:       pack,
		Command:    loaded.command,
		TotalCount: len(loaded.items),
		KeyCount:   len(loaded.itemsByKey),
		Categories: categories,
	}
}

func cloneCategorySummary(src CategorySummary) CategorySummary {
	return CategorySummary{
		Name:        src.Name,
		Aliases:     slices.Clone(src.Aliases),
		Description: src.Description,
		ImageCount:  src.ImageCount,
		Keys:        slices.Clone(src.Keys),
	}
}
