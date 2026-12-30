"""Compare exact page Intl results for seen, holdout and 20,000 seeded cases."""

from collections.abc import Callable
import hashlib
import json
from pathlib import Path
import random
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'blink-embed'))
from renderer import Cdp, ROOT, run, run_interruptible

SEEN = 'en-US en-GB fr-FR de-DE ar-EG ja-JP zh-CN hi-IN tr-TR'.split()
HOLDOUT = 'fa-IR th-TH bn-BD ru-RU pl-PL ko-KR he-IL zh-Hant-TW sv-SE es-MX sw-KE am-ET'.split()
FUZZ = SEEN + HOLDOUT + 'en-IN de-u-co-phonebk ja-u-ca-japanese ar-EG-u-nu-latn ta-IN fi-FI cy-GB uk-UA'.split()
SEED = 0xF1607
PERSONA = ROOT / 'oracle/frozen/persona'

INVENTORY = """
locales => {
  const out = {};
  for (const l of locales) {
    const words = new Intl.Segmenter(l,{granularity:'word'}).segment('Hello world! 中文');
    const plural = new Intl.PluralRules(l);
    out[l] = {
      date: new Intl.DateTimeFormat(l,{dateStyle:'full',timeStyle:'long',timeZone:'UTC'})
        .format(new Date('2020-02-03T04:05:06Z')),
      number: new Intl.NumberFormat(l,{style:'currency',currency:'EUR'}).format(12345.67),
      relative: new Intl.RelativeTimeFormat(l,{numeric:'auto'}).format(-1,'day'),
      plural: [0,1,2,5].map(n => plural.select(n)),
      collator: ['z','ä','a','Z'].sort(new Intl.Collator(l).compare),
      list: new Intl.ListFormat(l).format(['one','two','three']),
      display: new Intl.DisplayNames(l,{type:'region'}).of('US'),
      segments: Array.from(words, ({segment,isWordLike}) => ({segment,isWordLike}))
    };
  }
  out.supported = Object.fromEntries(['DateTimeFormat','NumberFormat','RelativeTimeFormat',
    'PluralRules','Collator','ListFormat','DisplayNames','Segmenter']
    .map(name => [name,Intl[name].supportedLocalesOf(locales)]));
  return out;
}
"""

PROBE = r"""
([kind, locale, seed]) => {
  const pick = (...items) => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return items[(seed >>> 0) % items.length];
  };
  const style = () => pick('short','medium','long','full');
  const width = () => pick('short','long','narrow');
  const value = pick(-0, -1.25, 1.25, 12345.675, -9876543.21, 0.0000125, 999950, 42);
  const date = new Date(pick('2024-03-10T06:59:59Z','2024-11-03T05:59:59Z',
    '2019-04-30T14:59:59Z','2020-02-29T23:59:59Z','1969-12-31T23:59:59Z'));
  const words = ['a','ä','Z','z','ß','ss','I','ı','İ','10','2','é','e\u0301','あ','ア'];
  function formatted(f, start, end) {
    return [f.resolvedOptions(), f.format(start), f.formatToParts(start),
            f.formatRange(start,end), f.formatRangeToParts(start,end)];
  }
  switch (kind) {
    case 'negotiation': {
      const requested = ['zz-ZZ', locale, 'fr-ca', locale];
      const options = {localeMatcher:pick('lookup','best fit')};
      return [Intl.getCanonicalLocales(requested), ...['DateTimeFormat','NumberFormat',
        'PluralRules','Segmenter','RelativeTimeFormat','Collator','ListFormat','DisplayNames']
        .map(name => [Intl[name].supportedLocalesOf(requested,options),
                      new Intl[name](requested,{...options,type:name==='DisplayNames'?'region':undefined})
                        .resolvedOptions()])];
    }
    case 'date': {
      const options = {dateStyle:style(), timeStyle:style(),
        hourCycle:pick('h11','h12','h23','h24'),
        calendar:pick('gregory','japanese','buddhist','islamic-umalqura','hebrew','persian','chinese','iso8601'),
        timeZone:pick('UTC','America/New_York','Asia/Kathmandu','Australia/Lord_Howe',
                      'Europe/Paris','Asia/Tokyo','Pacific/Apia','Africa/Cairo')};
      return formatted(new Intl.DateTimeFormat(locale,options),date,
                       new Date(+date + pick(2000,3600000,86400000,34560000000)));
    }
    case 'number': {
      const options = {style:pick('decimal','percent','currency','unit'),
        currency:pick('USD','JPY','KWD','EUR','INR'), currencyDisplay:pick('symbol','code','name','narrowSymbol'),
        currencySign:pick('accounting','standard'), unit:pick('kilometer-per-hour','byte','celsius','liter'),
        unitDisplay:width(), notation:pick('standard','compact','scientific','engineering'),
        compactDisplay:pick('short','long'), signDisplay:pick('auto','always','never','exceptZero','negative'),
        maximumFractionDigits:pick(0,1,2,3),
        roundingMode:pick('ceil','floor','expand','trunc','halfCeil','halfFloor','halfExpand','halfTrunc','halfEven')};
      return formatted(new Intl.NumberFormat(locale,options),value,value+pick(0,1,10000));
    }
    case 'collation': {
      const options = {sensitivity:pick('base','accent','case','variant'), numeric:pick(true,false),
                       caseFirst:pick('upper','lower','false'), usage:pick('search','sort')};
      const f = new Intl.Collator(locale,options);
      return [f.resolvedOptions(), words.map(w => w.localeCompare('i',locale,options)), words.sort(f.compare)];
    }
    case 'segment': {
      const text = pick('Hello world! 中文','ไทยไม่มีเว้นวรรค. Next?','👩🏽‍💻🇯🇵 e\u0301 क्‍ष!','Dr. Foo left.\r\n次です。');
      return ['grapheme','word','sentence'].map(granularity => {
        const f = new Intl.Segmenter(locale,{granularity});
        return [f.resolvedOptions(),Array.from(f.segment(text))];
      });
    }
    case 'plural': {
      const f = new Intl.PluralRules(locale,{type:pick('ordinal','cardinal'),minimumFractionDigits:pick(0,1,2)});
      return [f.resolvedOptions(),[0,1,2,3,5,11,21,101,value].map(n => f.select(n)),f.selectRange(1,5)];
    }
    case 'relative': {
      const f = new Intl.RelativeTimeFormat(locale,{numeric:pick('always','auto'),style:width()});
      const unit = pick('year','quarter','month','week','day','hour','minute','second');
      return [f.resolvedOptions(),f.format(-1,unit),f.format(value,unit),f.formatToParts(value,unit)];
    }
    case 'list': {
      const f = new Intl.ListFormat(locale,{type:pick('conjunction','disjunction','unit'),style:width()});
      const items = words.slice(0,pick(2,3,5,8));
      return [f.resolvedOptions(),f.format(items),f.formatToParts(items)];
    }
    case 'display': {
      const [type,code] = pick(['region','US'],['language','zh-Hant'],['script','Arab'],
        ['currency','JPY'],['calendar','hebrew'],['dateTimeField','weekday']);
      const f = new Intl.DisplayNames(locale,{type,style:width()});
      return [f.resolvedOptions(),f.of(code)];
    }
    case 'locale': {
      const l = new Intl.Locale(locale,{hourCycle:pick('h12','h23'),numeric:pick(true,false),
                                        numberingSystem:pick('latn','arab','deva')});
      return [l.toString(),l.baseName,l.language,l.script,l.region,l.maximize().toString(),
              l.minimize().toString(),l.getCalendars(),l.getCollations(),l.getHourCycles(),
              l.getNumberingSystems(),l.getTimeZones(),l.getTextInfo(),l.getWeekInfo()];
    }
    case 'prototype': {
      const text = pick('ﬁ e\u0301 ①','Å Å 가','İ I ß ΣΟΣ','ＡＢＣ ガ');
      return [date.toLocaleString(locale),date.toLocaleDateString(locale),date.toLocaleTimeString(locale),
              value.toLocaleString(locale),123456789012345678901n.toLocaleString(locale),
              [date,value].toLocaleString(locale),text.toLocaleLowerCase(locale),text.toLocaleUpperCase(locale),
              ...['NFC','NFD','NFKC','NFKD'].map(form => text.normalize(form))];
    }
    default: throw Error(kind);
  }
}
"""

KINDS = 'negotiation date number collation segment plural relative list display locale prototype'.split()


def corpus() -> dict[str, list[tuple[str, str, int]]]:
    rng = random.Random(SEED)
    return {
        'seen': [(kind, locale, i) for locale in SEEN for kind in KINDS for i in range(1, 9)],
        'holdout': [(kind, locale, i) for locale in HOLDOUT for kind in KINDS for i in range(9, 17)],
        'fuzz': [(rng.choice(KINDS), rng.choice(FUZZ), rng.randrange(1, 2**32)) for _ in range(20_000)],
    }


def observe(client: Cdp, origin: str) -> list[object]:
    page = client.page()
    client.send('Page.enable', session=page)
    client.send('Page.navigate', {'url': origin + '/first'}, session=page)
    client.wait_event('Page.loadEventFired', page, timeout=10)
    return observations(lambda expression: client.evaluate(page, expression))


def observations(evaluate: Callable[[str], object]) -> list[object]:
    identity = json.loads((PERSONA / 'headless-identity.json').read_text())['result']
    defaults = evaluate('Intl.DateTimeFormat().resolvedOptions()')
    if defaults != identity['dateTime']:
        raise ValueError(f'default DateTimeFormat differs from frozen persona: {defaults!r}')
    inventory = evaluate(f'({INVENTORY})({json.dumps(SEEN)})')
    frozen = json.loads((PERSONA / 'headless-intl.json').read_text())['result']
    if inventory != frozen:
        raise ValueError(f'Intl inventory differs from frozen persona: {inventory!r}')
    baseline = evaluate("""JSON.stringify([
        Intl.DateTimeFormat().resolvedOptions(),Intl.NumberFormat().resolvedOptions(),
        Intl.Collator().resolvedOptions(),new Intl.PluralRules().resolvedOptions(),
        new Date(0).toLocaleString(),(12345.67).toLocaleString(),
        ...['calendar','collation','currency','numberingSystem','timeZone','unit']
          .map(key => Intl.supportedValuesOf(key))])""")
    if not isinstance(baseline, str) or not baseline.startswith('['):
        raise ValueError(f'invalid Intl defaults and supported values: {baseline!r}')
    results: list[object] = [inventory, baseline]
    for split, cases in corpus().items():
        digest = hashlib.sha256()
        for offset in range(0, len(cases), 64):
            batch = cases[offset:offset+64]
            expression = f'{json.dumps(batch)}.map({PROBE}).map(x => JSON.stringify(x))'
            values = evaluate(expression)
            if not isinstance(values, list) or len(values) != len(batch):
                raise ValueError(f'incomplete {split} batch at {offset}')
            for case, value in zip(batch, values, strict=True):
                if not isinstance(value, str) or not value.startswith('['):
                    raise ValueError(f'invalid result for {case}: {value!r}')
                digest.update(value.encode('utf-8') + b'\n')
                results.append((split, case, value))
        print(f'{split} {len(cases)} SHA-256 {digest.hexdigest()}', flush=True)
    return results


if __name__ == '__main__':
    run_interruptible(lambda: run(observe, __doc__), force_on_second=True)
