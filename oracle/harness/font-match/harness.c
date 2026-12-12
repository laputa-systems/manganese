#define _POSIX_C_SOURCE 200809L
#include <fontconfig/fontconfig.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>

struct asset {
    const char *path;
    const unsigned char *start;
    const unsigned char *end;
};
#include "assets.h"

static FcConfig *init(void) {
    const char *scratch = getenv("GOLDENS_SCRATCH");
    if (!scratch)
        return NULL;
    char path[4096];
    const char *dirs[] = {"fontconfig", "fontconfig/conf.d", "fonts", "fonts/noto"};
    for (size_t i = 0; i < sizeof(dirs) / sizeof(*dirs); ++i) {
        if (snprintf(path, sizeof(path), "%s/%s", scratch, dirs[i]) >= (int)sizeof(path)
            || mkdir(path, 0700))
            return NULL;
    }
    for (size_t i = 0; i < sizeof(assets) / sizeof(*assets); ++i) {
        if (snprintf(path, sizeof(path), "%s/%s", scratch, assets[i].path) >= (int)sizeof(path))
            return NULL;
        FILE *file = fopen(path, "wb");
        if (!file)
            return NULL;
        size_t size = assets[i].end - assets[i].start;
        int ok = fwrite(assets[i].start, 1, size, file) == size;
        if (fclose(file) || !ok)
            return NULL;
    }
    if (snprintf(path, sizeof(path), "%s/fontconfig", scratch) >= (int)sizeof(path))
        return NULL;
    if (setenv("HOME", "/nonexistent", 1) || setenv("XDG_CONFIG_HOME", "/nonexistent", 1)
        || setenv("XDG_CACHE_HOME", scratch, 1) || setenv("FC_LANG", "en", 1)
        || setenv("FONTCONFIG_PATH", path, 1))
        return NULL;
    if (snprintf(path, sizeof(path), "%s/fontconfig/fonts.conf", scratch) >= (int)sizeof(path))
        return NULL;
    if (setenv("FONTCONFIG_FILE", path, 1))
        return NULL;
    FcConfig *config = FcConfigCreate();
    if (!config || !FcConfigParseAndLoad(config, (const FcChar8 *)path, FcTrue)
        || !FcConfigBuildFonts(config) || !FcConfigSetCurrent(config)) {
        if (config)
            FcConfigDestroy(config);
        return NULL;
    }
    FcFontSet *fonts = FcConfigGetFonts(config, FcSetSystem);
    if (!fonts || fonts->nfont != FONT_COUNT) {
        FcConfigDestroy(config);
        FcFini();
        return NULL;
    }
    return config;
}

static const char *string(FcPattern *pattern, const char *object, int index) {
    FcChar8 *value;
    return FcPatternGetString(pattern, object, index, &value) == FcResultMatch
        ? (const char *)value : NULL;
}

static int integer(FcPattern *pattern, const char *object) {
    int value;
    return FcPatternGetInteger(pattern, object, 0, &value) == FcResultMatch ? value : 0;
}

static int weight(unsigned css) {
    const unsigned points[][2] = {{100, FC_WEIGHT_THIN}, {200, FC_WEIGHT_EXTRALIGHT},
        {300, FC_WEIGHT_LIGHT}, {350, FC_WEIGHT_DEMILIGHT}, {380, FC_WEIGHT_BOOK},
        {400, FC_WEIGHT_REGULAR}, {500, FC_WEIGHT_MEDIUM}, {600, FC_WEIGHT_DEMIBOLD},
        {700, FC_WEIGHT_BOLD}, {800, FC_WEIGHT_EXTRABOLD}, {900, FC_WEIGHT_BLACK},
        {1000, FC_WEIGHT_EXTRABLACK}};
    if (css < points[0][0])
        return points[0][1];
    for (size_t i = 1; i < sizeof(points) / sizeof(*points); ++i) {
        if (css <= points[i][0]) {
            return points[i-1][1] + (css - points[i-1][0]) * (points[i][1] - points[i-1][1])
                / (points[i][0] - points[i-1][0]);
        }
    }
    return FC_WEIGHT_EXTRABLACK;
}

static FcPattern *family_request(FcConfig *config, const char *family, unsigned css, unsigned slant) {
    const int slants[] = {FC_SLANT_ROMAN, FC_SLANT_ITALIC, FC_SLANT_OBLIQUE};
    FcPattern *pattern = FcPatternCreate();
    FcPatternAddString(pattern, FC_FAMILY, (const FcChar8 *)family);
    FcPatternAddInteger(pattern, FC_WEIGHT, weight(css));
    FcPatternAddInteger(pattern, FC_WIDTH, FC_WIDTH_NORMAL);
    FcPatternAddInteger(pattern, FC_SLANT, slants[slant]);
    FcPatternAddBool(pattern, FC_SCALABLE, FcTrue);
    FcPatternAddString(pattern, FC_FONT_WRAPPER, (const FcChar8 *)"SFNT");
    FcConfigSubstitute(config, pattern, FcMatchPattern);
    FcDefaultSubstitute(pattern);
    return pattern;
}

static FcPattern *fallback_request(FcConfig *config, const char *lang) {
    FcPattern *pattern = FcPatternCreate();
    if (*lang)
        FcPatternAddString(pattern, FC_LANG, (const FcChar8 *)lang);
    FcPatternAddBool(pattern, FC_SCALABLE, FcTrue);
    FcConfigSubstitute(config, pattern, FcMatchPattern);
    FcDefaultSubstitute(pattern);
    if (!*lang)
        FcPatternDel(pattern, FC_LANG);
    return pattern;
}

static int acceptable(FcPattern *font, const char *family, const char *substituted) {
    if (!*family || !strcasecmp(family, "sans") || !strcasecmp(family, "serif")
        || !strcasecmp(family, "monospace"))
        return 1;
    for (int i = 0; i < 255; ++i) {
        const char *name = string(font, FC_FAMILY, i);
        if (!name)
            break;
        if (!strcasecmp(name, family) || (substituted && !strcasecmp(name, substituted)))
            return 1;
    }
    return 0;
}

static const char *file_name(FcPattern *font) {
    const char *path = string(font, FC_FILE, 0);
    const char *last = path ? strrchr(path, '/') : NULL;
    return last ? last + 1 : path;
}

static size_t reply(FcPattern *font, unsigned char output[256]) {
    const char *file = file_name(font);
    if (!file || strlen(file) > 250)
        return 1;
    unsigned index = (unsigned)integer(font, FC_INDEX);
    output[0] = 1;
    output[1] = index >> 24;
    output[2] = index >> 16;
    output[3] = index >> 8;
    output[4] = index;
    memcpy(output + 5, file, strlen(file));
    return 5 + strlen(file);
}

static uint32_t u32be(const unsigned char *bytes) {
    return (uint32_t)bytes[0] << 24 | (uint32_t)bytes[1] << 16 | (uint32_t)bytes[2] << 8 | bytes[3];
}

static size_t match(FcConfig *config, unsigned char *record, size_t length, unsigned char output[256]) {
    if (length < 5 || length > 2053)
        return 1;
    for (size_t i = 5; i < length; ++i) {
        if (record[i] < 32 || record[i] > 126)
            return 1;
    }
    record[length] = 0;
    const char *text = (const char *)record + 5;
    FcResult result;
    size_t size = 1;
    if (record[0] == 0 && record[1] == 0 && record[2] <= 2) {
        unsigned css = (unsigned)record[3] << 8 | record[4];
        if (!css || css > 1000)
            return 1;
        FcPattern *query = family_request(config, text, css, record[2]);
        const char *substituted = string(query, FC_FAMILY, 0);
        FcPattern *font = FcFontMatch(config, query, &result);
        if (font && acceptable(font, text, substituted)) {
            size = reply(font, output);
        } else {
            FcFontSet *set = FcFontSort(config, query, FcFalse, NULL, &result);
            if (set) {
                if (set->nfont && acceptable(set->fonts[0], text, substituted))
                    size = reply(set->fonts[0], output);
                FcFontSetDestroy(set);
            }
        }
        if (font)
            FcPatternDestroy(font);
        FcPatternDestroy(query);
    } else if (record[0] == 1) {
        uint32_t code = u32be(record + 1);
        if (code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff))
            return 1;
        FcPattern *query = fallback_request(config, text);
        FcFontSet *set = FcFontSort(config, query, FcFalse, NULL, &result);
        if (set) {
            for (int i = 0; i < set->nfont; ++i) {
                FcPattern *font = set->fonts[i];
                FcCharSet *coverage;
                if (FcPatternGetCharSet(font, FC_CHARSET, 0, &coverage) == FcResultMatch
                    && FcCharSetHasChar(coverage, code)) {
                    size = reply(font, output);
                    break;
                }
            }
            FcFontSetDestroy(set);
        }
        FcPatternDestroy(query);
    }
    return size;
}

static int serve(FcConfig *config) {
    unsigned char header[4];
    if (fread(header, 1, 4, stdin) != 4 || memcmp(header, "MGB1", 4)
        || fwrite(header, 1, 4, stdout) != 4 || fflush(stdout))
        return 1;
    size_t size;
    while ((size = fread(header, 1, 4, stdin)) != 0) {
        unsigned char record[4097], output[256] = {0};
        uint32_t length = u32be(header);
        if (size != 4 || length >= sizeof(record) || fread(record, 1, length, stdin) != length)
            return 1;
        size = match(config, record, length, output);
        unsigned char response[4] = {0, 0, size >> 8, size};
        if (fwrite(response, 1, 4, stdout) != 4 || fwrite(output, 1, size, stdout) != size
            || fflush(stdout))
            return 1;
    }
    return ferror(stdin) != 0;
}

static void dump_faces(FcConfig *config) {
    FcFontSet *set = FcConfigGetFonts(config, FcSetSystem);
    for (int i = 0; i < set->nfont; ++i) {
        FcPattern *font = set->fonts[i];
        printf("%s\t%d\t%d\t%d\t%d\t%d\t%d\t%d\t%s\t", file_name(font), integer(font, FC_INDEX),
            integer(font, FC_WEIGHT), integer(font, FC_SLANT), integer(font, FC_WIDTH),
            integer(font, FC_GENERIC_FAMILY), integer(font, FC_ORDER), integer(font, FC_FONTVERSION),
            string(font, FC_POSTSCRIPT_NAME, 0));
        for (int j = 0; string(font, FC_FAMILY, j); ++j)
            printf("%s%s", j ? "|" : "", string(font, FC_FAMILY, j));
        FcLangSet *langs;
        putchar('\t');
        if (FcPatternGetLangSet(font, FC_LANG, 0, &langs) == FcResultMatch) {
            FcStrSet *names = FcLangSetGetLangs(langs);
            FcStrList *list = FcStrListCreate(names);
            const FcChar8 *name;
            while ((name = FcStrListNext(list)))
                printf("%s,", name);
            FcStrListDone(list);
            FcStrSetDestroy(names);
        }
        FcCharSet *coverage;
        putchar('\t');
        if (FcPatternGetCharSet(font, FC_CHARSET, 0, &coverage) == FcResultMatch) {
            FcChar32 map[FC_CHARSET_MAP_SIZE], next;
            for (FcChar32 base = FcCharSetFirstPage(coverage, map, &next);
                 base != FC_CHARSET_DONE; base = FcCharSetNextPage(coverage, map, &next))
                for (unsigned j = 0; j < FC_CHARSET_MAP_SIZE * 32; ++j)
                    if (map[j / 32] & (UINT32_C(1) << (j % 32)))
                        printf("%x,", base + j);
        }
        putchar('\n');
    }
}

static void dump_pattern(FcPattern *query) {
    const char *first = string(query, FC_FAMILY, 0);
    printf("%s\t%d\t", first ? first : "", integer(query, FC_GENERIC_FAMILY));
    for (int i = 0; string(query, FC_LANG, i); ++i)
        printf("%s%s", i ? "," : "", string(query, FC_LANG, i));
    putchar('\t');
    for (int i = 0;; ++i) {
        FcValue v;
        FcValueBinding binding;
        if (FcPatternGetWithBinding(query, FC_FAMILY, i, &v, &binding) != FcResultMatch)
            break;
        printf("%s%d:%s", i ? "|" : "", binding == FcValueBindingStrong, v.u.s);
    }
    putchar('\n');
}

int main(int argc, char **argv) {
    FcConfig *config = init();
    if (!config) {
        fputs("cannot initialize embedded frozen Fontconfig configuration\n", stderr);
        return 1;
    }
    int status = 0;
    if (argc == 2 && !strcmp(argv[1], "metadata")) {
        dump_faces(config);
    } else if (argc == 2 && !strcmp(argv[1], "patterns")) {
        char family[4096];
        const char *locales[] = {"", "und-zsye", "und-zmth"};
        for (size_t i = 0; i < sizeof(locales) / sizeof(*locales); ++i) {
            FcPattern *fallback = fallback_request(config, locales[i]);
            dump_pattern(fallback);
            FcPatternDestroy(fallback);
        }
        while (fgets(family, sizeof(family), stdin)) {
            family[strcspn(family, "\n")] = 0;
            FcPattern *query = family_request(config, family, 400, 0);
            dump_pattern(query);
            FcPatternDestroy(query);
        }
    } else if (argc == 1) {
        status = serve(config);
    } else {
        status = 1;
    }
    FcConfigDestroy(config);
    FcFini();
    return status;
}
