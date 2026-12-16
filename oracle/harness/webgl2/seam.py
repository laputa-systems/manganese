import math
import re
import struct


class SeamRefusal(Exception):
    pass


class Unknown(Exception):
    pass


def f32(value: float) -> float:
    try:
        return struct.unpack('<f', struct.pack('<f', value))[0]
    except OverflowError:
        return math.copysign(math.inf, value)


def f32_bits(value: float) -> int:
    return struct.unpack('<I', struct.pack('<f', f32(value)))[0]


def is_subnormal_bits(bits: int) -> bool:
    return bits & 0x7F800000 == 0 and bits & 0x007FFFFF != 0


def parse_number(text: str) -> float:
    s = text.strip()
    if not s:
        return 0.0
    for prefix, radix in (('0x', 16), ('0X', 16), ('0b', 2), ('0B', 2), ('0o', 8), ('0O', 8)):
        if s.startswith(prefix):
            try:
                return float(int(s[len(prefix):], radix))
            except ValueError:
                return math.nan
    if s in ('Infinity', '+Infinity'):
        return math.inf
    if s == '-Infinity':
        return -math.inf
    if s in ('NaN', '+NaN', '-NaN'):
        return math.nan
    try:
        return float(s)
    except ValueError:
        return math.nan


def parse_wire(data: bytes):
    p = 0
    if len(data) < 17 or data[0] != 1:
        raise ValueError('opcode')
    p = 1
    read = list(data[p:p + 4]); p += 4
    clear = list(data[p:p + 4]); p += 4
    instances, topology, vertex_count, index_count, index_type, attr_count = data[p:p + 6]
    p += 6
    layouts = []
    for _ in range(attr_count):
        if p + 5 > len(data):
            raise ValueError('layout')
        layouts.append(tuple(data[p:p + 5]))
        p += 5
    if p + 2 > len(data):
        raise ValueError('buffer length')
    buffer_len = struct.unpack_from('<H', data, p)[0]; p += 2
    if p + buffer_len > len(data):
        raise ValueError('buffer')
    buffer = bytes(data[p:p + buffer_len]); p += buffer_len
    texts = []
    for _ in range(3):
        if p + 2 > len(data):
            raise ValueError('text length')
        n = struct.unpack_from('<H', data, p)[0]; p += 2
        if p + n > len(data):
            raise ValueError('text')
        texts.append(data[p:p + n].decode('ascii'))
        p += n
    indices = []
    for _ in range(index_count):
        if index_type == 0:
            if p + 1 > len(data):
                raise ValueError('index')
            indices.append(data[p]); p += 1
        else:
            if p + 2 > len(data):
                raise ValueError('index')
            indices.append(struct.unpack_from('<H', data, p)[0]); p += 2
    if p != len(data):
        raise ValueError('trailing')
    return {
        'read': read, 'clear': clear, 'instances': instances, 'topology': topology,
        'vertex_count': vertex_count, 'index_count': index_count, 'index_type': index_type,
        'layouts': layouts, 'buffer': buffer, 'uniform_spec': texts[0],
        'vs': texts[1], 'fs': texts[2], 'indices': indices,
    }


def fetched_rows(fields):
    instances = fields['instances']
    if instances == 0:
        return {}
    if fields['indices']:
        sentinel = 255 if fields['index_type'] == 0 else 65535
        vertex_rows = {index for index in fields['indices'] if index != sentinel}
    else:
        vertex_rows = set(range(fields['vertex_count']))
    if not vertex_rows:
        return {}
    rows = {}
    for attr_index, (location, size, stride, offset, divisor) in enumerate(fields['layouts']):
        attr_rows = set()
        if divisor == 0:
            attr_rows.update(vertex_rows)
        else:
            for instance in range(instances):
                attr_rows.add(instance // divisor)
        rows[attr_index] = attr_rows
    return rows


def fetched_component_bits(buffer, layout, row):
    _location, size, stride, offset, _divisor = layout
    stride = stride if stride else size * 4
    start = row * stride + offset
    for component in range(size):
        pos = start + component * 4
        if pos < len(buffer):
            chunk = buffer[pos:pos + 4]
            chunk = chunk + b'\x00' * (4 - len(chunk))
            yield struct.unpack('<I', chunk)[0]
        else:
            yield 0


def has_subnormal_inputs(fields):
    rows = fetched_rows(fields)
    for entry in fields['uniform_spec'].split(';'):
        if not entry:
            continue
        if '=' not in entry:
            continue
        lhs, rhs = entry.split('=', 1)
        if ':' not in lhs:
            continue
        kind, _name = lhs.split(':', 1)
        if kind in ('f1', 'f2', 'f3', 'f4', 'm2'):
            for text in rhs.split(','):
                value = parse_number(text)
                if math.isfinite(value) and is_subnormal_bits(f32_bits(value)):
                    return True
    for attr_index, attr_rows in rows.items():
        layout = fields['layouts'][attr_index]
        for row in attr_rows:
            for bits in fetched_component_bits(fields['buffer'], layout, row):
                if is_subnormal_bits(bits):
                    return True
    return False


TOKEN_RE = re.compile(r'''
    (?P<space>\s+)
  | (?P<line_comment>//[^\n]*)
  | (?P<block_comment>/\*.*?\*/)
  | (?P<number>0[xX][0-9a-fA-F]+|(?:\d+\.\d*|\.\d+|\d+)(?:[eE][+-]?\d+)?)
  | (?P<ident>[A-Za-z_][A-Za-z0-9_]*)
  | (?P<op><<=|>>=|<=|>=|==|!=|&&|\|\||\^\^|<<|>>|\+\+|--|\+=|-=|\*=|/=|%=|&=|\^=|\|=)
  | (?P<single>[+\-*/%<>=!&|^~?:;,.()\[\]{}#])
''', re.VERBOSE | re.DOTALL)


def tokenize(source: str):
    tokens = []
    pos = 0
    while pos < len(source):
        match = TOKEN_RE.match(source, pos)
        if not match:
            raise Unknown('token')
        pos = match.end()
        if match.lastgroup in ('space', 'line_comment', 'block_comment'):
            continue
        tokens.append(match.group(0))
    return tokens


def s32(value: int) -> int:
    value &= 0xFFFFFFFF
    return value - 0x100000000 if value >= 0x80000000 else value


class Value:
    def __init__(self, kind: str, values: tuple):
        self.kind = kind
        self.values = values
        if kind == 'float' and any(math.isfinite(v) and is_subnormal_bits(f32_bits(v)) for v in values):
            raise SeamRefusal('float subnormal')


def scalar_binary(op: str, kind: str, x, y):
    if kind == 'int':
        x = s32(x); y = s32(y)
        if op == '+':
            return s32(x + y)
        if op == '-':
            return s32(x - y)
        if op == '*':
            return s32(x * y)
        if op == '/':
            if y == 0 or (x == -2147483648 and y == -1):
                raise SeamRefusal('integer division')
            quotient = abs(x) // abs(y)
            if (x < 0) != (y < 0):
                quotient = -quotient
            return s32(quotient)
        if op == '%':
            if y == 0 or x < 0 or y < 0:
                raise SeamRefusal('integer modulo')
            return s32(x % y)
        if op in ('<<', '>>'):
            if not 0 <= y <= 31:
                raise SeamRefusal('integer shift')
            return s32(x << y if op == '<<' else x >> y)
        if op == '&':
            return s32(x & y)
        if op == '|':
            return s32(x | y)
        if op == '^':
            return s32(x ^ y)
        raise Unknown(op)
    if op in ('+', '-', '*', '/'):
        x = f32(x); y = f32(y)
        if op == '+':
            result = x + y
        elif op == '-':
            result = x - y
        elif op == '*':
            result = x * y
        else:
            if y == 0.0:
                if x == 0.0 or math.isnan(x):
                    result = math.nan
                else:
                    result = math.copysign(math.inf, x) * math.copysign(1.0, y)
            else:
                result = x / y
        return f32(result)
    raise Unknown(op)


def binary_values(op: str, a: Value, b: Value) -> Value:
    if a.kind not in ('int', 'float') or b.kind not in ('int', 'float'):
        raise Unknown('types')
    if a.kind == 'float' or b.kind == 'float':
        if op not in ('+', '-', '*', '/'):
            raise Unknown(op)
        kind = 'float'
        conv = lambda v: f32(float(v))
    else:
        kind = 'int'
        conv = lambda v: v
    if len(a.values) == 1 and len(b.values) == 1:
        return Value(kind, (scalar_binary(op, kind, conv(a.values[0]), conv(b.values[0])),))
    if len(a.values) != len(b.values) and len(a.values) != 1 and len(b.values) != 1:
        raise Unknown('shape')
    length = max(len(a.values), len(b.values))
    out = []
    for i in range(length):
        x = a.values[0 if len(a.values) == 1 else i]
        y = b.values[0 if len(b.values) == 1 else i]
        out.append(scalar_binary(op, kind, conv(x), conv(y)))
    return Value(kind, tuple(out))


PRECEDENCE = [
    ('||',), ('&&',), ('|',), ('^',), ('&',), ('==', '!='),
    ('<', '<=', '>', '>='), ('<<', '>>'), ('+', '-'), ('*', '/', '%'),
]


class ExprParser:
    def __init__(self, tokens):
        self.tokens = tokens
        self.pos = 0

    def peek(self):
        return self.tokens[self.pos] if self.pos < len(self.tokens) else None

    def take(self):
        token = self.peek()
        if token is None:
            raise Unknown('eof')
        self.pos += 1
        return token

    def parse(self):
        value = self.binary(0)
        if self.pos != len(self.tokens):
            raise Unknown('trailing')
        return value

    def binary(self, level):
        if level == len(PRECEDENCE):
            return self.unary()
        left = self.binary(level + 1)
        while self.peek() in PRECEDENCE[level]:
            op = self.take()
            right = self.binary(level + 1)
            left = binary_values(op, left, right)
        return left

    def unary(self):
        token = self.peek()
        if token in ('+', '-', '~'):
            self.take()
            value = self.unary()
            if value.kind == 'int':
                if token == '+':
                    return value
                if token == '-':
                    return Value('int', tuple(s32(-v) for v in value.values))
                if token == '~':
                    return Value('int', tuple(s32(~v) for v in value.values))
            if value.kind == 'float' and token in ('+', '-'):
                if token == '+':
                    return value
                return Value('float', tuple(f32(-v) for v in value.values))
            raise Unknown('unary')
        return self.primary()

    def primary(self):
        token = self.take()
        if token == '(':
            value = self.binary(0)
            if self.take() != ')':
                raise Unknown('paren')
            return value
        if re.fullmatch(r'0[xX][0-9a-fA-F]+', token):
            return Value('int', (s32(int(token, 16)),))
        if re.fullmatch(r'\d+', token):
            return Value('int', (s32(int(token, 10)),))
        if re.fullmatch(r'(?:\d+\.\d*|\.\d+|\d+)(?:[eE][+-]?\d+)?', token):
            return Value('float', (f32(float(token)),))
        if token in ('ivec2', 'ivec3', 'ivec4', 'vec2', 'vec3', 'vec4'):
            if self.take() != '(':
                raise Unknown('ctor')
            args = []
            if self.peek() != ')':
                while True:
                    args.append(self.binary(0))
                    if self.peek() == ',':
                        self.take()
                        continue
                    break
            if self.take() != ')':
                raise Unknown('ctor')
            kind = 'int' if token.startswith('i') else 'float'
            vals = []
            for arg in args:
                if kind == 'float':
                    vals.extend(f32(float(v)) for v in arg.values)
                else:
                    if arg.kind != 'int':
                        raise Unknown('ctor')
                    vals.extend(arg.values)
            expected = {'2': 2, '3': 3, '4': 4}[token[-1]]
            if len(vals) != expected:
                raise Unknown('ctor length')
            return Value(kind, tuple(vals))
        if token in ('true', 'false'):
            return Value('int', (1 if token == 'true' else 0,))
        raise Unknown('ident')


def constant_refusal(source: str) -> bool:
    try:
        tokens = tokenize(source)
    except Unknown:
        return False
    for index, token in enumerate(tokens):
        if token != '=':
            continue
        depth = 0
        end = index + 1
        while end < len(tokens):
            current = tokens[end]
            if current in '([{':
                depth += 1
            elif current in ')]}':
                if depth == 0:
                    break
                depth -= 1
            elif current == ';' and depth == 0:
                break
            end += 1
        if end >= len(tokens) or tokens[end] != ';':
            continue
        try:
            ExprParser(tokens[index + 1:end]).parse()
        except SeamRefusal:
            return True
        except Unknown:
            continue
    return False


def declared_refusal(request: bytes) -> bool:
    try:
        fields = parse_wire(request)
    except (ValueError, UnicodeDecodeError):
        return False
    try:
        if has_subnormal_inputs(fields):
            return True
        return constant_refusal(fields['vs']) or constant_refusal(fields['fs'])
    except Exception:
        return False
