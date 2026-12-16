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
    (?P<line_comment>//[^\n]*)
  | (?P<block_comment>/\*.*?\*/)
  | (?P<space>\s+)
  | (?P<number>0[xX][0-9a-fA-F]+|(?:\d+\.\d*|\.\d+|\d+)(?:[eE][+-]?\d+)?)
  | (?P<ident>[A-Za-z_][A-Za-z0-9_]*)
  | (?P<op><<=|>>=|<=|>=|==|!=|&&|\|\||\^\^|<<|>>|\+\+|--|\+=|-=|\*=|/=|%=|&=|\^=|\|=)
  | (?P<single>[+\-*/%<>=!&|^~?:;,.()\[\]{}#])
''', re.VERBOSE | re.DOTALL)


class SeamRefusal(Exception):
    pass


class Unknown(Exception):
    pass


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


def js_to_i32(value: float) -> int:
    if not math.isfinite(value) or value == 0.0:
        return 0
    truncated = math.trunc(value)
    modulo = truncated % 4294967296
    if modulo >= 2147483648:
        modulo -= 4294967296
    return int(modulo)


BUILTIN_CONSTANTS = {
    'gl_MaxVertexAttribs': 16, 'gl_MaxVertexUniformVectors': 4096,
    'gl_MaxVertexOutputVectors': 32, 'gl_MaxVertexTextureImageUnits': 32,
    'gl_MaxCombinedTextureImageUnits': 64, 'gl_MaxTextureImageUnits': 32,
    'gl_MaxFragmentUniformVectors': 4096, 'gl_MaxFragmentInputVectors': 32,
    'gl_MaxDrawBuffers': 8, 'gl_MinProgramTexelOffset': -8,
    'gl_MaxProgramTexelOffset': 7,
}

TYPE_ALIASES = {'mat2x2': 'mat2', 'mat3x3': 'mat3', 'mat4x4': 'mat4'}
BUILTIN_TYPES = {
    'void', 'bool', 'int', 'float',
    'vec2', 'vec3', 'vec4', 'ivec2', 'ivec3', 'ivec4',
    'bvec2', 'bvec3', 'bvec4', 'mat2', 'mat3', 'mat4',
    'sampler2D', 'samplerCube', 'uint', 'uvec2', 'uvec3', 'uvec4',
    'sampler3D', 'sampler2DArray', 'sampler2DShadow', 'samplerCubeShadow',
    'isampler2D', 'usampler2D',
}
QUALIFIERS = {
    'const', 'uniform', 'in', 'out', 'inout', 'varying', 'attribute',
    'centroid', 'flat', 'smooth', 'invariant', 'lowp', 'mediump', 'highp',
}
STAGE_QUALIFIERS = {'const', 'uniform', 'in', 'out', 'inout', 'varying', 'attribute', 'invariant', 'lowp', 'mediump', 'highp'}


class Val:
    __slots__ = ('ty', 'data')

    def __init__(self, ty, data):
        self.ty = ty
        self.data = list(data)

    def __repr__(self):
        return f'{self.ty}:{self.data}'


UNKNOWN = Val('unknown', [])


def is_unknown(val):
    return val is None or val.ty == 'unknown'


def base_kind(ty):
    if ty in ('float',) or ty.startswith('vec') or ty.startswith('mat'):
        return 'float'
    if ty in ('int',) or ty.startswith('ivec'):
        return 'int'
    if ty in ('bool',) or ty.startswith('bvec'):
        return 'bool'
    return ty


def ty_len(ty):
    if ty.startswith('mat'):
        n = int(ty[3:])
        return n * n
    m = re.fullmatch(r'[ib]?vec(\d)', ty)
    if m:
        return int(m.group(1))
    return 1


def is_float_val(val):
    return base_kind(val.ty) == 'float'


def make_scalar(kind, value):
    if kind == 'int':
        return Val('int', [s32(int(value))])
    if kind == 'bool':
        return Val('bool', [1 if value else 0])
    return Val('float', [f32(float(value))])


def make_vec(kind, n, data):
    if kind == 'int':
        ty = 'int' if n == 1 else f'ivec{n}'
    elif kind == 'bool':
        ty = 'bool' if n == 1 else f'bvec{n}'
    else:
        ty = 'float' if n == 1 else f'vec{n}'
    return Val(ty, data)


def fcheck(val):
    if val.ty == 'unknown':
        return val
    if base_kind(val.ty) == 'float':
        for value in val.data:
            if is_subnormal_bits(f32_bits(value)):
                raise SeamRefusal('float subnormal')
    return val


def int_edge(op, x, y):
    if op == '/':
        return y == 0 or (x == -2147483648 and y == -1)
    if op == '%':
        return y == 0 or x < 0 or y < 0
    if op in ('<<', '>>'):
        return not (0 <= y <= 31)
    return False


def int_binary(op, x, y):
    x = s32(x); y = s32(y)
    if op == '+':
        return s32(x + y)
    if op == '-':
        return s32(x - y)
    if op == '*':
        return s32(x * y)
    if op == '/':
        quotient = abs(x) // abs(y)
        if (x < 0) != (y < 0):
            quotient = -quotient
        return s32(quotient)
    if op == '%':
        return s32(x % y)
    if op == '<<':
        return s32(x << y)
    if op == '>>':
        return s32(x >> y)
    if op == '&':
        return s32(x & y)
    if op == '|':
        return s32(x | y)
    if op == '^':
        return s32(x ^ y)
    raise Unknown(op)


def float_binary(op, x, y):
    x = f32(x); y = f32(y)
    if op == '+':
        result = x + y
    elif op == '-':
        result = x - y
    elif op == '*':
        result = x * y
    elif op == '/':
        if y == 0.0:
            if x == 0.0 or math.isnan(x):
                result = math.nan
            else:
                result = math.copysign(math.inf, x) * math.copysign(1.0, y)
        else:
            result = x / y
    else:
        raise Unknown(op)
    return f32(result)


def broadcast(op, a, b, lane_op):
    if is_unknown(a) or is_unknown(b):
        return UNKNOWN
    if len(a.data) == 1 and len(b.data) == 1:
        return make_scalar(base_kind(a.ty), lane_op(a.data[0], b.data[0]))
    if len(a.data) != len(b.data) and len(a.data) != 1 and len(b.data) != 1:
        raise Unknown('shape')
    n = max(len(a.data), len(b.data))
    out = []
    for i in range(n):
        x = a.data[0 if len(a.data) == 1 else i]
        y = b.data[0 if len(b.data) == 1 else i]
        out.append(lane_op(x, y))
    return make_vec(base_kind(a.ty) if base_kind(a.ty) == base_kind(b.ty) else 'float', n, out)


def truth(val):
    if is_unknown(val):
        return None
    if base_kind(val.ty) == 'bool':
        return bool(val.data[0])
    return bool(val.data[0])


def apply_unary(op, val):
    if is_unknown(val):
        return UNKNOWN
    if op in ('++', '--'):
        raise Unknown('inc')
    if op == '!':
        if base_kind(val.ty) != 'bool':
            raise Unknown('not')
        return make_scalar('bool', not val.data[0])
    if op == '~':
        if base_kind(val.ty) != 'int':
            raise Unknown('bitnot')
        return make_vec('int', len(val.data), [s32(~v) for v in val.data])
    if op == '-':
        if base_kind(val.ty) == 'int':
            return make_vec('int', len(val.data), [s32(-v) for v in val.data])
        if base_kind(val.ty) == 'float':
            return fcheck(make_vec('float', len(val.data), [f32(-f32(v)) for v in val.data]))
    if op == '+':
        return val
    raise Unknown(op)


def apply_binary(op, a, b):
    if is_unknown(a) or is_unknown(b):
        if op in ('/', '%', '<<', '>>'):
            raise Unknown('unknown-int-op')
        return UNKNOWN
    if op in ('&&', '||', '^^'):
        if base_kind(a.ty) != 'bool' or base_kind(b.ty) != 'bool':
            raise Unknown('boolop')
        x = bool(a.data[0]); y = bool(b.data[0])
        r = (x and y) if op == '&&' else (x or y) if op == '||' else (x ^ y)
        return make_scalar('bool', r)
    if op in ('==', '!='):
        if a.ty != b.ty:
            if base_kind(a.ty) != base_kind(b.ty):
                raise Unknown('eqtype')
        if len(a.data) != len(b.data):
            raise Unknown('eqshape')
        eq = all((x == y) for x, y in zip(a.data, b.data))
        return make_scalar('bool', eq if op == '==' else not eq)
    if op in ('<', '<=', '>', '>='):
        if len(a.data) != 1 or len(b.data) != 1 or a.ty != b.ty:
            raise Unknown('rel')
        x = a.data[0]; y = b.data[0]
        r = {'<': x < y, '<=': x <= y, '>': x > y, '>=': x >= y}[op]
        return make_scalar('bool', r)
    if op in ('+', '-', '*', '/'):
        if base_kind(a.ty) == 'float' or base_kind(b.ty) == 'float':
            if base_kind(a.ty) != 'float' or base_kind(b.ty) != 'float':
                raise Unknown('mixed')
            if a.ty.startswith('mat') or b.ty.startswith('mat'):
                return matrix_float_op(op, a, b)
            result = broadcast(op, a, b, lambda x, y: float_binary(op, x, y))
            return fcheck(result)
        if base_kind(a.ty) == 'int' and base_kind(b.ty) == 'int':
            if op == '/':
                return broadcast(op, a, b, lambda x, y: int_checked_binary('/', x, y))
            return broadcast(op, a, b, lambda x, y: int_binary(op, x, y))
        raise Unknown('arith')
    if op in ('%', '<<', '>>', '&', '|', '^'):
        if base_kind(a.ty) != 'int' or base_kind(b.ty) != 'int':
            raise Unknown('intop')
        if op in ('<<', '>>') and len(a.data) == 1 and len(b.data) > 1:
            raise Unknown('shift')
        return broadcast(op, a, b, lambda x, y: int_checked_binary(op, x, y))
    raise Unknown(op)


def int_checked_binary(op, x, y):
    if int_edge(op, s32(x), s32(y)):
        raise SeamRefusal('integer operand')
    return int_binary(op, x, y)


def matrix_float_op(op, a, b):
    if op == '*' and a.ty.startswith('mat') and b.ty.startswith('mat'):
        n = int(a.ty[3:])
        m = int(b.ty[3:])
        if n != m:
            raise Unknown('matmul')
        out = [0.0] * (n * n)
        for col in range(n):
            for row in range(n):
                total = 0.0
                for k in range(n):
                    total += f32(f32(a.data[k * n + row]) * f32(b.data[col * n + k]))
                out[col * n + row] = f32(total)
        return fcheck(Val(f'mat{n}', out))
    if op == '*' and a.ty.startswith('mat'):
        n = int(a.ty[3:])
        if len(b.data) != n:
            raise Unknown('matvec')
        out = [0.0] * n
        for row in range(n):
            total = 0.0
            for k in range(n):
                total += f32(f32(a.data[k * n + row]) * f32(b.data[k]))
            out[row] = f32(total)
        return fcheck(make_vec('float', n, out))
    if op == '*' and b.ty.startswith('mat'):
        n = int(b.ty[3:])
        if len(a.data) != n:
            raise Unknown('vecmat')
        out = [0.0] * n
        for col in range(n):
            total = 0.0
            for k in range(n):
                total += f32(f32(a.data[k]) * f32(b.data[col * n + k]))
            out[col] = f32(total)
        return fcheck(make_vec('float', n, out))
    if a.ty.startswith('mat') or b.ty.startswith('mat'):
        mat = a if a.ty.startswith('mat') else b
        other = b if mat is a else a
        if len(other.data) == 1:
            out = []
            for x in mat.data:
                out.append(float_binary(op, other.data[0], x) if mat is not b else float_binary(op, x, other.data[0]))
            return fcheck(Val(mat.ty, out))
    raise Unknown('mat')


def swizzle_indices(mask):
    sets = ['xyzw', 'rgba', 'stpq']
    for alphabet in sets:
        if all(c in alphabet for c in mask):
            return [alphabet.index(c) for c in mask]
    raise Unknown('swizzle')


def apply_field(val, field):
    if is_unknown(val):
        return UNKNOWN
    if len(field) == 1 and '.' in field:
        raise Unknown('field')
    if base_kind(val.ty) in ('float', 'int', 'bool') or val.ty.startswith('vec') or val.ty.startswith('ivec') or val.ty.startswith('bvec'):
        if len(val.data) == 1 and len(field) == 1:
            return val
        indices = swizzle_indices(field)
        if any(i >= len(val.data) for i in indices):
            raise Unknown('swizzle range')
        kind = base_kind(val.ty)
        if len(indices) == 1:
            return make_scalar(kind, val.data[indices[0]])
        return make_vec(kind, len(indices), [val.data[i] for i in indices])
    raise Unknown('field')


def apply_index(base, idx):
    if is_unknown(base) or is_unknown(idx):
        return UNKNOWN
    if base.ty.startswith('mat'):
        n = int(base.ty[3:])
        col = int(idx.data[0])
        if col < 0 or col >= n:
            raise Unknown('mat col')
        start = col * n
        return make_vec('float', n, base.data[start:start + n])
    if base.ty.startswith('vec') or base.ty.startswith('ivec') or base.ty.startswith('bvec'):
        i = int(idx.data[0])
        if i < 0 or i >= len(base.data):
            raise Unknown('vec index')
        return make_scalar(base_kind(base.ty), base.data[i])
    raise Unknown('index')


def scalar_convert(raw, src_kind, dst_kind):
    if src_kind == dst_kind:
        return raw
    if dst_kind == 'float':
        if src_kind == 'int':
            return f32(float(s32(raw)))
        if src_kind == 'bool':
            return 1.0 if raw else 0.0
    if dst_kind == 'int':
        if src_kind == 'float':
            value = f32(raw)
            if math.isnan(value) or math.isinf(value):
                return 0
            return s32(int(math.trunc(value)))
        if src_kind == 'bool':
            return 1 if raw else 0
    if dst_kind == 'bool':
        if src_kind == 'float':
            return 0 if raw == 0.0 else 1
        if src_kind == 'int':
            return 1 if raw != 0 else 0
    raise Unknown('convert')


def construct_val(ty, args):
    if any(is_unknown(a) for a in args):
        return UNKNOWN
    ty = TYPE_ALIASES.get(ty, ty)
    if ty.startswith('mat'):
        n = int(ty[3:])
        if len(args) == 1 and len(args[0].data) == 1:
            raw = args[0].data[0]
            src_kind = base_kind(args[0].ty)
            conv = scalar_convert(raw, src_kind, 'float')
            data = [0.0] * (n * n)
            for i in range(n):
                data[i * n + i] = f32(float(conv))
            return fcheck(Val(f'mat{n}', data))
        if len(args) == 1 and args[0].ty.startswith('mat'):
            src = args[0]
            m = int(src.ty[3:])
            data = [0.0] * (n * n)
            for col in range(n):
                for row in range(n):
                    if col < m and row < m:
                        data[col * n + row] = src.data[col * m + row]
                    elif col == row:
                        data[col * n + row] = 1.0
            return fcheck(Val(f'mat{n}', data))
        if len(args) == 1 and len(args[0].data) >= n * n:
            data = [f32(float(v)) for v in args[0].data[:n * n]]
            return fcheck(Val(f'mat{n}', data))
        if len(args) >= 1:
            flat = []
            for a in args:
                flat.extend(a.data)
            if len(flat) >= n * n:
                data = [f32(float(v)) for v in flat[:n * n]]
                return fcheck(Val(f'mat{n}', data))
        raise Unknown('mat ctor')
    if not (ty in ('float', 'int', 'bool') or re.fullmatch(r'[ib]?vec[234]', ty)):
        raise Unknown('ctor type')
    kind = base_kind(ty)
    n = ty_len(ty)
    if len(args) == 1 and len(args[0].data) == 1:
        conv = scalar_convert(args[0].data[0], base_kind(args[0].ty), kind)
        return fcheck(make_vec(kind, n, [conv] * n))
    vals = []
    for a in args:
        src_kind = base_kind(a.ty)
        for v in a.data:
            vals.append(scalar_convert(v, src_kind, kind))
    if len(vals) < n:
        raise Unknown('ctor len')
    return fcheck(make_vec(kind, n, vals[:n]))


def builtin_call(name, args):
    if name in ('texture', 'texture2D', 'textureCube', 'textureLod', 'textureProj', 'dFdx', 'dFdy', 'fwidth'):
        return UNKNOWN
    if any(is_unknown(a) for a in args):
        return UNKNOWN
    def map_unary(fn):
        a = args[0]
        out = []
        for v in a.data:
            r = fn(f32(v)) if base_kind(a.ty) == 'float' else fn(v)
            out.append(f32(r) if base_kind(a.ty) == 'float' else r)
        if base_kind(args[0].ty) == 'bool':
            return make_vec('bool', len(out), out)
        return fcheck(make_vec(base_kind(args[0].ty), len(out), out))
    if name in ('radians', 'degrees', 'sin', 'cos', 'tan', 'asin', 'acos', 'atan', 'exp', 'log', 'exp2', 'log2', 'sqrt', 'inversesqrt', 'abs', 'sign', 'floor', 'ceil', 'fract'):
        if name == 'abs':
            return map_unary(lambda x: abs(x))
        if name == 'sign':
            return map_unary(lambda x: 0.0 if x == 0 else (1.0 if x > 0 else -1.0))
        if name == 'floor':
            return map_unary(lambda x: math.floor(x))
        if name == 'ceil':
            return map_unary(lambda x: math.ceil(x))
        if name == 'fract':
            return map_unary(lambda x: x - math.floor(x))
        if name == 'sqrt':
            return map_unary(lambda x: math.sqrt(x) if x >= 0 else math.nan)
        if name == 'inversesqrt':
            return map_unary(lambda x: 1.0 / math.sqrt(x) if x > 0 else math.nan)
        if name in ('exp', 'exp2'):
            return map_unary(lambda x: math.exp(x) if name == 'exp' else 2.0 ** x)
        if name in ('log', 'log2'):
            return map_unary(lambda x: math.log(x) if name == 'log' else math.log2(x))
        if name in ('sin', 'cos', 'tan', 'asin', 'acos', 'atan'):
            fn = getattr(math, name)
            return map_unary(fn)
        if name == 'radians':
            return map_unary(lambda x: x * math.pi / 180.0)
        if name == 'degrees':
            return map_unary(lambda x: x * 180.0 / math.pi)
    if name == 'pow' and len(args) == 2:
        a, b = args
        if len(a.data) != len(b.data) and len(a.data) != 1 and len(b.data) != 1:
            raise Unknown('pow')
        n = max(len(a.data), len(b.data))
        out = []
        for i in range(n):
            x = a.data[0 if len(a.data) == 1 else i]
            y = b.data[0 if len(b.data) == 1 else i]
            try:
                r = x ** y
            except Exception:
                r = math.nan
            out.append(f32(r))
        return fcheck(make_vec('float', n, out))
    if name in ('dot', 'distance', 'length', 'normalize', 'cross', 'reflect', 'refract', 'faceforward', 'mix', 'clamp', 'min', 'max', 'step', 'smoothstep', 'mod', 'matrixCompMult'):
        return builtin_vector(name, args)
    if name in ('any', 'all', 'not', 'lessThan', 'lessThanEqual', 'greaterThan', 'greaterThanEqual', 'equal', 'notEqual'):
        if name == 'any':
            return make_scalar('bool', any(a for a in args[0].data))
        if name == 'all':
            return make_scalar('bool', all(a for a in args[0].data))
        if name == 'not':
            return make_vec('bool', len(args[0].data), [not a for a in args[0].data])
        a, b = args
        fn = {
            'lessThan': lambda x, y: x < y, 'lessThanEqual': lambda x, y: x <= y,
            'greaterThan': lambda x, y: x > y, 'greaterThanEqual': lambda x, y: x >= y,
            'equal': lambda x, y: x == y, 'notEqual': lambda x, y: x != y,
        }[name]
        return make_vec('bool', len(a.data), [fn(x, y) for x, y in zip(a.data, b.data)])
    raise Unknown('builtin ' + name)


def builtin_vector(name, args):
    if name == 'dot':
        a, b = args
        total = 0.0
        for x, y in zip(a.data, b.data):
            total = f32(f32(total + f32(x * y)))
        return fcheck(make_scalar('float', total))
    if name == 'distance':
        diff = apply_binary('-', args[0], args[1])
        return builtin_vector('length', [diff])
    if name == 'length':
        a = args[0]
        total = f32(0.0)
        for x in a.data:
            total = f32(total + f32(f32(x) * f32(x)))
        return fcheck(make_scalar('float', f32(math.sqrt(total))))
    if name == 'normalize':
        a = args[0]
        total = f32(0.0)
        for x in a.data:
            total = f32(total + f32(f32(x) * f32(x)))
        inv = f32(1.0 / math.sqrt(total)) if total > 0 else math.inf
        return fcheck(make_vec('float', len(a.data), [f32(x * inv) for x in a.data]))
    if name == 'cross':
        a, b = args
        ax, ay, az = a.data; bx, by, bz = b.data
        return fcheck(make_vec('float', 3, [f32(ay * bz - az * by), f32(az * bx - ax * bz), f32(ax * by - ay * bx)]))
    if name in ('mix', 'clamp', 'min', 'max', 'step', 'smoothstep', 'mod'):
        if name == 'mix':
            a, b, t = args
            def lane(x, y, z): return f32(x + f32(z * f32(y - x)))
        elif name == 'clamp':
            x, lo, hi = args
            def lane(v, l, h): return min(max(v, l), h)
        elif name == 'min':
            a, b = args
            def lane(x, y): return x if x < y else y
        elif name == 'max':
            a, b = args
            def lane(x, y): return x if x > y else y
        elif name == 'step':
            a, b = args
            def lane(x, y): return 0.0 if y < x else 1.0
        elif name == 'smoothstep':
            e0, e1, x = args
            def lane(a, b, v):
                t = min(max(f32(f32(v - a) / f32(b - a)), 0.0), 1.0)
                return f32(t * t * f32(3.0 - 2.0 * t))
            return broadcast3(lane, e0, e1, x)
        else:
            a, b = args
            def lane(x, y):
                if y == 0:
                    return math.nan
                return f32(x - y * math.floor(x / y))
        if len(args) == 3 and name != 'smoothstep':
            return broadcast3(lane, *args)
        a, b = args
        if len(a.data) != len(b.data) and len(a.data) != 1 and len(b.data) != 1:
            raise Unknown('builtin shape')
        n = max(len(a.data), len(b.data))
        out = [f32(lane(a.data[0 if len(a.data) == 1 else i], b.data[0 if len(b.data) == 1 else i])) for i in range(n)]
        return fcheck(make_vec('float', n, out))
    if name == 'matrixCompMult':
        a, b = args
        return fcheck(Val(a.ty, [f32(x * y) for x, y in zip(a.data, b.data)]))
    if name in ('reflect', 'faceforward', 'refract'):
        a, b = args[:2]
        if name == 'reflect':
            d = builtin_vector('dot', [b, a])
            return fcheck(apply_binary('-', a, apply_binary('*', b, make_scalar('float', f32(2.0 * d.data[0])))))
        return UNKNOWN
    raise Unknown('builtin ' + name)


def broadcast3(fn, a, b, c):
    n = max(len(a.data), len(b.data), len(c.data))
    out = []
    for i in range(n):
        x = a.data[0 if len(a.data) == 1 else i]
        y = b.data[0 if len(b.data) == 1 else i]
        z = c.data[0 if len(c.data) == 1 else i]
        out.append(f32(fn(x, y, z)))
    return fcheck(make_vec('float', n, out))


def default_val(ty):
    ty = TYPE_ALIASES.get(ty, ty)
    kind = base_kind(ty)
    n = ty_len(ty)
    if kind == 'int':
        return make_vec('int', n, [0] * n)
    if kind == 'bool':
        return make_vec('bool', n, [0] * n)
    if kind == 'float':
        return make_vec('float', n, [0.0] * n)
    if ty.startswith('sampler'):
        return make_scalar('int', 0)
    return UNKNOWN


class Parser:
    def __init__(self, tokens):
        self.tokens = tokens
        self.pos = 0
        self.struct_names = set()

    def peek(self, offset=0):
        index = self.pos + offset
        return self.tokens[index] if index < len(self.tokens) else None

    def take(self):
        token = self.peek()
        if token is None:
            raise Unknown('eof')
        self.pos += 1
        return token

    def accept(self, token):
        if self.peek() == token:
            self.pos += 1
            return True
        return False

    def expect(self, token):
        if self.take() != token:
            raise Unknown('expected ' + token)

    def is_ident(self, token):
        return token is not None and re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]*', token) is not None

    def starts_decl(self):
        token = self.peek()
        if token in QUALIFIERS or token in ('layout', 'struct'):
            return True
        if token in BUILTIN_TYPES:
            return True
        if token in self.struct_names:
            return True
        return False

    def parse_qualifiers(self):
        quals = {'qual': set(), 'location': None}
        while True:
            token = self.peek()
            if token == 'layout':
                self.take()
                self.expect('(')
                inner = []
                depth = 1
                while depth > 0:
                    t = self.take()
                    if t == '(':
                        depth += 1
                    elif t == ')':
                        depth -= 1
                        if depth == 0:
                            break
                    inner.append(t)
                if len(inner) >= 3 and inner[0] == 'location' and inner[1] == '=':
                    try:
                        quals['location'] = int(inner[2], 0)
                    except ValueError:
                        raise Unknown('layout')
                continue
            if token in QUALIFIERS:
                quals['qual'].add(token)
                self.take()
                continue
            break
        return quals

    def parse_type(self, quals=None):
        if quals is None:
            quals = self.parse_qualifiers()
        token = self.take()
        if token == 'struct':
            name = self.take()
            if not self.is_ident(name):
                raise Unknown('struct')
            self.struct_names.add(name)
            if self.peek() == '{':
                self.skip_braces()
            return 'struct:' + name, quals
        token = TYPE_ALIASES.get(token, token)
        if token not in BUILTIN_TYPES and token not in self.struct_names:
            raise Unknown('type ' + token)
        return token, quals

    def skip_braces(self):
        self.expect('{')
        depth = 1
        while depth > 0:
            t = self.take()
            if t == '{':
                depth += 1
            elif t == '}':
                depth -= 1

    def parse_declarators(self, allow_init=True):
        declarators = []
        while True:
            name = self.take()
            if not self.is_ident(name):
                raise Unknown('decl name')
            array = None
            if self.accept('['):
                if self.peek() != ']':
                    array = self.parse_assign()
                self.expect(']')
            init = None
            if allow_init and self.accept('='):
                init = self.parse_assign()
            declarators.append((name, array, init))
            if not self.accept(','):
                break
        return declarators

    def parse_program(self):
        items = []
        while self.peek() is not None:
            if self.accept(';'):
                continue
            if self.peek() == 'precision':
                self.take()
                while self.take() != ';':
                    pass
                continue
            if self.peek() == '#':
                while self.take() != ';' and self.peek() is not None:
                    pass
                continue
            if self.peek() == 'struct' and self.peek(1) != '(':
                self.take()
                name = self.take()
                self.struct_names.add(name)
                self.skip_braces()
                self.expect(';')
                items.append(('struct', name))
                continue
            quals = self.parse_qualifiers()
            ty, quals = self.parse_type(quals)
            name = self.take()
            if not self.is_ident(name):
                raise Unknown('top name')
            if self.peek() == '(':
                params = self.parse_params()
                if self.peek() == '{':
                    body = self.parse_block()
                    items.append(('func', ty, name, params, body))
                else:
                    self.expect(';')
                    items.append(('proto', ty, name, params))
                continue
            if self.accept(';'):
                items.append(('decl', ty, quals, [(name, None, None)]))
                continue
            self.pos -= 1
            declarators = self.parse_declarators()
            self.expect(';')
            items.append(('decl', ty, quals, declarators))
        return items

    def parse_params(self):
        self.expect('(')
        params = []
        if self.accept(')'):
            return params
        if self.peek() == 'void' and self.peek(1) == ')':
            self.take(); self.take()
            return params
        while True:
            quals = self.parse_qualifiers()
            ty, quals = self.parse_type(quals)
            name = None
            array = None
            if self.is_ident(self.peek()) and self.peek() not in BUILTIN_TYPES:
                name = self.take()
                if self.accept('['):
                    if self.peek() != ']':
                        array = self.parse_assign()
                    self.expect(']')
            params.append((quals, ty, name, array))
            if self.accept(','):
                continue
            self.expect(')')
            break
        return params

    def parse_block(self):
        self.expect('{')
        stmts = []
        while not self.accept('}'):
            stmts.append(self.parse_stmt())
        return ('block', stmts)

    def parse_stmt(self):
        token = self.peek()
        if token == '{':
            return self.parse_block()
        if token == ';':
            self.take()
            return ('empty',)
        if token == 'if':
            self.take(); self.expect('(')
            cond = self.parse_expr()
            self.expect(')')
            yes = self.parse_stmt()
            no = self.parse_stmt() if self.accept('else') else None
            return ('if', cond, yes, no)
        if token == 'for':
            self.take(); self.expect('(')
            if self.accept(';'):
                init = None
            elif self.starts_decl():
                quals = self.parse_qualifiers()
                ty, quals = self.parse_type(quals)
                decls = self.parse_declarators()
                self.expect(';')
                init = ('decl', ty, quals, decls)
            else:
                init = ('expr', self.parse_expr())
                self.expect(';')
            cond = None if self.peek() == ';' else self.parse_expr()
            self.expect(';')
            step = None if self.peek() == ')' else self.parse_expr()
            self.expect(')')
            body = self.parse_stmt()
            return ('for', init, cond, step, body)
        if token == 'while':
            self.take(); self.expect('(')
            cond = self.parse_expr()
            self.expect(')')
            body = self.parse_stmt()
            return ('while', cond, body)
        if token == 'do':
            self.take()
            body = self.parse_stmt()
            self.expect('while'); self.expect('(')
            cond = self.parse_expr(); self.expect(')'); self.expect(';')
            return ('do', body, cond)
        if token == 'return':
            self.take()
            value = None if self.accept(';') else self.parse_expr()
            if value is not None:
                self.expect(';')
            return ('return', value)
        if token == 'break':
            self.take(); self.expect(';'); return ('break',)
        if token == 'continue':
            self.take(); self.expect(';'); return ('continue',)
        if token == 'discard':
            self.take(); self.expect(';'); return ('discard',)
        if token == 'precision':
            self.take()
            while self.take() != ';':
                pass
            return ('empty',)
        if token in ('switch', 'case', 'default'):
            raise Unknown('switch')
        if self.starts_decl():
            quals = self.parse_qualifiers()
            ty, quals = self.parse_type(quals)
            decls = self.parse_declarators()
            self.expect(';')
            return ('decl', ty, quals, decls)
        expr = self.parse_expr()
        self.expect(';')
        return ('expr', expr)

    def parse_expr(self):
        left = self.parse_assign()
        while self.accept(','):
            right = self.parse_assign()
            left = ('comma', left, right)
        return left

    def parse_assign(self):
        left = self.parse_ternary()
        op = self.peek()
        if op in ('=', '+=', '-=', '*=', '/=', '%=', '<<=', '>>=', '&=', '^=', '|='):
            self.take()
            right = self.parse_assign()
            return ('assign', op, left, right)
        return left

    def parse_ternary(self):
        cond = self.parse_binary(0)
        if self.accept('?'):
            yes = self.parse_expr()
            self.expect(':')
            no = self.parse_assign()
            return ('ternary', cond, yes, no)
        return cond

    BINARY_LEVELS = [
        ['||'], ['&&'], ['^^'], ['|'], ['^'], ['&'],
        ['==', '!='], ['<', '<=', '>', '>='], ['<<', '>>'], ['+', '-'], ['*', '/', '%'],
    ]

    def parse_binary(self, level):
        if level == len(self.BINARY_LEVELS):
            return self.parse_unary()
        left = self.parse_binary(level + 1)
        while self.peek() in self.BINARY_LEVELS[level]:
            op = self.take()
            right = self.parse_binary(level + 1)
            left = ('binary', op, left, right)
        return left

    def parse_unary(self):
        token = self.peek()
        if token in ('+', '-', '!', '~', '++', '--'):
            self.take()
            return ('unary', token, self.parse_unary())
        return self.parse_postfix()

    def parse_postfix(self):
        node = self.parse_primary()
        while True:
            if self.accept('['):
                idx = self.parse_expr()
                self.expect(']')
                node = ('index', node, idx)
            elif self.accept('.'):
                field = self.take()
                if not self.is_ident(field):
                    raise Unknown('field')
                node = ('field', node, field)
            elif self.peek() in ('++', '--'):
                op = self.take()
                node = ('post', op, node)
            else:
                break
        return node

    def parse_primary(self):
        token = self.take()
        if token == '(':
            expr = self.parse_expr()
            self.expect(')')
            return expr
        if token in ('true', 'false'):
            return ('bool', token == 'true')
        if re.fullmatch(r'0[xX][0-9a-fA-F]+', token):
            return ('int', s32(int(token, 16)))
        if re.fullmatch(r'\d+', token):
            return ('int', s32(int(token, 10)))
        if re.fullmatch(r'(?:\d+\.\d*|\.\d+|\d+)(?:[eE][+-]?\d+)?', token):
            return ('float', f32(float(token)))
        if self.is_ident(token):
            if self.peek() == '(':
                self.take()
                args = []
                if self.peek() != ')':
                    while True:
                        args.append(self.parse_assign())
                        if self.accept(','):
                            continue
                        break
                self.expect(')')
                return ('call', token, args)
            return ('ident', token)
        raise Unknown('primary ' + str(token))


def strip_version(source):
    end = source.find('\n')
    if end < 0:
        return ''
    return source[end + 1:]


def parse_source(source):
    tokens = tokenize(strip_version(source))
    p = Parser(tokens)
    items = p.parse_program()
    return items


EvalSignal = object()


class ConstEnv:
    def __init__(self):
        self.scopes = [{}]

    def push(self):
        self.scopes.append({})

    def pop(self):
        self.scopes.pop()

    def lookup(self, name):
        for scope in reversed(self.scopes):
            if name in scope:
                return scope[name]
        return None

    def define(self, name, value):
        self.scopes[-1][name] = value


def const_eval(expr, env):
    kind = expr[0]
    if kind == 'int':
        return Val('int', [s32(expr[1])])
    if kind == 'bool':
        return Val('bool', [1 if expr[1] else 0])
    if kind == 'float':
        val = Val('float', [f32(expr[1])])
        return fcheck(val)
    if kind == 'ident':
        name = expr[1]
        found = env.lookup(name)
        if found is not None:
            return found
        if name in BUILTIN_CONSTANTS:
            return Val('int', [s32(BUILTIN_CONSTANTS[name])])
        if name == '__VERSION__':
            return Val('int', [300])
        return None
    if kind == 'unary':
        op = expr[1]
        inner = const_eval(expr[2], env)
        if op in ('++', '--'):
            return None
        if inner is None:
            return None
        try:
            return apply_unary(op, inner)
        except Unknown:
            return None
    if kind == 'post':
        const_eval(expr[2], env)
        return None
    if kind == 'binary':
        op = expr[1]
        a = const_eval(expr[2], env)
        b = const_eval(expr[3], env)
        if a is None or b is None:
            return None
        try:
            return apply_binary(op, a, b)
        except Unknown:
            return None
    if kind == 'ternary':
        c = const_eval(expr[1], env)
        y = const_eval(expr[2], env)
        n = const_eval(expr[3], env)
        if c is not None and base_kind(c.ty) == 'bool':
            chosen = y if c.data[0] else n
            return chosen
        return None
    if kind == 'assign':
        const_eval(expr[2], env)
        const_eval(expr[3], env)
        return None
    if kind == 'comma':
        const_eval(expr[2], env)
        const_eval(expr[3], env)
        return None
    if kind == 'call':
        name = expr[1]
        args = [const_eval(arg, env) for arg in expr[2]]
        if any(arg is None for arg in args):
            return None
        try:
            candidate = TYPE_ALIASES.get(name, name)
            if candidate in BUILTIN_TYPES and not candidate.startswith('sampler') and candidate != 'void':
                return construct_val(candidate, args)
            return builtin_call(candidate, args)
        except Unknown:
            return None
    if kind == 'field':
        base = const_eval(expr[1], env)
        if base is None:
            return None
        try:
            return apply_field(base, expr[2])
        except Unknown:
            return None
    if kind == 'index':
        base = const_eval(expr[1], env)
        idx = const_eval(expr[2], env)
        if base is None or idx is None:
            return None
        try:
            return apply_index(base, idx)
        except Unknown:
            return None
    return None


def scan_const_init_scope(items, env):
    for item in items:
        if item[0] == 'decl':
            _, ty, quals, decls = item
            for name, array, init in decls:
                if array is not None:
                    const_eval(array, env)
                value = const_eval(init, env) if init is not None else None
                if 'const' in quals['qual'] and value is not None:
                    env.define(name, value)
        elif item[0] == 'func':
            _, ty, name, params, body = item
            env.push()
            scan_const_stmt(body, env)
            env.pop()


def scan_const_stmt(stmt, env):
    kind = stmt[0]
    if kind == 'block':
        env.push()
        for child in stmt[1]:
            scan_const_stmt(child, env)
        env.pop()
    elif kind == 'decl':
        _, ty, quals, decls = stmt
        for name, array, init in decls:
            if array is not None:
                const_eval(array, env)
            value = const_eval(init, env) if init is not None else None
            if 'const' in quals['qual'] and value is not None:
                env.define(name, value)
    elif kind == 'expr':
        const_eval(stmt[1], env)
    elif kind == 'if':
        const_eval(stmt[1], env)
        scan_const_stmt(stmt[2], env)
        if stmt[3] is not None:
            scan_const_stmt(stmt[3], env)
    elif kind == 'for':
        _, init, cond, step, body = stmt
        env.push()
        if init is not None:
            scan_const_stmt(init, env)
        if cond is not None:
            const_eval(cond, env)
        if step is not None:
            const_eval(step, env)
        scan_const_stmt(body, env)
        simulate_float_loop(init, cond, step, env)
        env.pop()
    elif kind == 'while' or kind == 'do':
        raise SeamRefusal('unsupported loop')
    elif kind == 'return':
        if stmt[1] is not None:
            const_eval(stmt[1], env)


def loop_condition(op, cur, limit):
    if op == '<':
        return cur < limit
    if op == '<=':
        return cur <= limit
    if op == '>':
        return cur > limit
    if op == '>=':
        return cur >= limit
    if op == '==':
        return cur == limit
    if op == '!=':
        return cur != limit
    return False


def simulate_float_loop(init, cond, step, env):
    if not (init and init[0] == 'decl'):
        return
    _, ty, quals, decls = init
    ty = TYPE_ALIASES.get(ty, ty)
    if ty != 'float' or len(decls) != 1:
        return
    var_name, array, init_expr = decls[0]
    if array is not None or init_expr is None:
        return
    init_val = const_eval(init_expr, env)
    if init_val is None or base_kind(init_val.ty) != 'float' or len(init_val.data) != 1:
        return
    if cond is None or cond[0] != 'binary':
        return
    op, lhs, rhs = cond[1], cond[2], cond[3]
    if op not in ('<', '<=', '>', '>=', '==', '!='):
        return
    if lhs[0] != 'ident' or lhs[1] != var_name:
        return
    bound_val = const_eval(rhs, env)
    if bound_val is None or base_kind(bound_val.ty) != 'float' or len(bound_val.data) != 1:
        return
    delta = None
    if step is not None:
        if step[0] == 'post' and step[1] in ('++', '--') and step[2][0] == 'ident' and step[2][1] == var_name:
            delta = 1.0 if step[1] == '++' else -1.0
        elif step[0] == 'unary' and step[1] in ('++', '--') and step[2][0] == 'ident' and step[2][1] == var_name:
            delta = 1.0 if step[1] == '++' else -1.0
        elif step[0] == 'assign' and step[1] in ('+=', '-=') and step[2][0] == 'ident' and step[2][1] == var_name:
            rhs_val = const_eval(step[3], env)
            if rhs_val is not None and base_kind(rhs_val.ty) == 'float' and len(rhs_val.data) == 1:
                delta = rhs_val.data[0] if step[1] == '+=' else -rhs_val.data[0]
    if delta is None or not math.isfinite(delta) or delta == 0.0:
        return
    cur = init_val.data[0]
    limit = bound_val.data[0]
    if not math.isfinite(cur) or not math.isfinite(limit):
        return
    if is_subnormal_bits(f32_bits(cur)) or is_subnormal_bits(f32_bits(limit)) or is_subnormal_bits(f32_bits(delta)):
        raise SeamRefusal('float loop step')
    if not loop_condition(op, cur, limit):
        return
    for _ in range(4096):
        cur = f32(cur + delta)
        if is_subnormal_bits(f32_bits(cur)):
            raise SeamRefusal('float loop step')
        if not loop_condition(op, cur, limit):
            return


def scan_const_program(items):
    env = ConstEnv()
    scan_const_init_scope(items, env)
    env.scopes = [env.scopes[0]]


def parse_uniform_spec(spec):
    entries = []
    for entry in spec.split(';'):
        if not entry:
            continue
        if entry.count('=') != 1:
            continue
        lhs, rhs = entry.split('=', 1)
        if lhs.count(':') != 1:
            continue
        kind, name = lhs.split(':', 1)
        if not name or kind not in ('f1', 'f2', 'f3', 'f4', 'i1', 'i2', 'i3', 'i4', 'm2'):
            continue
        parts = rhs.split(',')
        counts = {'f1': 1, 'f2': 2, 'f3': 3, 'f4': 4, 'i1': 1, 'i2': 2, 'i3': 3, 'i4': 4, 'm2': 4}
        if len(parts) != counts[kind]:
            continue
        entries.append((kind, name, parts))
    return entries


def uniform_val_from_spec(kind, parts):
    if kind[0] == 'i':
        data = [js_to_i32(parse_number(part)) for part in parts]
        return make_vec('int', len(data), data)
    data = [f32(parse_number(part)) for part in parts]
    if kind == 'm2':
        return Val('mat2', data)
    return make_vec('float', len(data), data)


def gather_uniform_values(entries):
    values = {}
    kinds = {}
    for kind, name, parts in entries:
        values[name] = uniform_val_from_spec(kind, parts)
        kinds[name] = kind
    return values, kinds


class ReturnSignal(Exception):
    def __init__(self, value=None):
        self.value = value


class BreakSignal(Exception):
    pass


class ContinueSignal(Exception):
    pass


class DiscardSignal(Exception):
    pass


class VarCell:
    __slots__ = ('val',)

    def __init__(self, val):
        self.val = val


class ArrayCell:
    __slots__ = ('ty', 'items')

    def __init__(self, ty, items):
        self.ty = ty
        self.items = items


class LRef:
    def __init__(self, getter, setter):
        self.getter = getter
        self.setter = setter

    def get(self):
        return self.getter()

    def set(self, val):
        self.setter(val)


class ProxyLRef(LRef):
    pass


class RuntimeEnv:
    def __init__(self):
        self.scopes = [{}]

    def push(self):
        self.scopes.append({})

    def pop(self):
        self.scopes.pop()

    def lookup(self, name):
        for scope in reversed(self.scopes):
            if name in scope:
                return scope[name]
        return None

    def define(self, name, cell):
        self.scopes[-1][name] = cell


class StageProgram:
    def __init__(self, items, vertex):
        self.items = items
        self.vertex = vertex
        self.functions = {}
        for item in items:
            if item[0] == 'func':
                _, ret_ty, name, params, body = item
                self.functions.setdefault(name, []).append((ret_ty, params, body))
        self.used = self.compute_used()

    def compute_used(self):
        used = set()
        visited_functions = set()
        pending = []

        def walk_expr(expr):
            if expr is None:
                return
            kind = expr[0]
            if kind == 'ident':
                used.add(expr[1])
            elif kind == 'call':
                for arg in expr[2]:
                    walk_expr(arg)
                name = expr[1]
                if name in self.functions and name not in visited_functions:
                    visited_functions.add(name)
                    pending.append(name)
            elif kind in ('unary', 'post'):
                walk_expr(expr[2])
            elif kind in ('binary', 'assign'):
                walk_expr(expr[2]); walk_expr(expr[3])
            elif kind == 'ternary':
                walk_expr(expr[1]); walk_expr(expr[2]); walk_expr(expr[3])
            elif kind == 'comma':
                walk_expr(expr[2]); walk_expr(expr[3])
            elif kind == 'field':
                walk_expr(expr[1])
            elif kind == 'index':
                walk_expr(expr[1]); walk_expr(expr[2])

        def walk_stmt(stmt):
            kind = stmt[0]
            if kind == 'block':
                for child in stmt[1]:
                    walk_stmt(child)
            elif kind == 'decl':
                for _name, array, init in stmt[3]:
                    walk_expr(array); walk_expr(init)
            elif kind == 'expr':
                walk_expr(stmt[1])
            elif kind == 'if':
                walk_expr(stmt[1]); walk_stmt(stmt[2])
                if stmt[3] is not None:
                    walk_stmt(stmt[3])
            elif kind == 'for':
                if stmt[1] is not None:
                    walk_stmt(stmt[1])
                walk_expr(stmt[2]); walk_expr(stmt[3]); walk_stmt(stmt[4])
            elif kind == 'while':
                walk_expr(stmt[1]); walk_stmt(stmt[2])
            elif kind == 'do':
                walk_stmt(stmt[1]); walk_expr(stmt[2])
            elif kind == 'return':
                walk_expr(stmt[1])

        for item in self.items:
            if item[0] == 'decl':
                for _name, array, init in item[3]:
                    walk_expr(array); walk_expr(init)
        if 'main' in self.functions:
            visited_functions.add('main')
            pending.append('main')
        while pending:
            name = pending.pop()
            for _ret, _params, body in self.functions[name]:
                if body is not None:
                    walk_stmt(body)
        return used

    def top_globals(self):
        result = {}
        for item in self.items:
            if item[0] == 'decl':
                ty, quals, decls = item[1], item[2], item[3]
                for name, array, init in decls:
                    result[name] = (ty, quals, array, init)
        return result


def propagate_unknown(op, a, b):
    if is_unknown(a) or is_unknown(b):
        if op in ('/', '%', '<<', '>>'):
            raise Unknown('unknown-int-op')
        return UNKNOWN
    return None


class Interpreter:
    def __init__(self, items, vertex, uniforms, attrs=None, varyings=None, instance=0, frag_coord=None):
        self.prog = StageProgram(items, vertex)
        self.vertex = vertex
        self.uniforms = uniforms
        self.attrs = attrs or {}
        self.varyings = varyings or {}
        self.instance = instance
        self.frag_coord = frag_coord
        self.env = RuntimeEnv()
        self.outputs = {}
        self.declared_ins = []
        self.declared_outs = []
        self.declared_uniforms = {}
        self.call_stack = []

    def initialize(self):
        env = self.env
        for item in self.prog.items:
            if item[0] != 'decl':
                continue
            _, ty, quals, decls = item
            qual = quals['qual']
            ty_norm = TYPE_ALIASES.get(ty, ty)
            for name, array_expr, init in decls:
                if 'uniform' in qual:
                    self.declared_uniforms[name] = ty_norm
                    val = self.uniforms.get(name, default_val(ty_norm))
                    if val.ty != ty_norm and not (ty_norm.startswith('struct')):
                        val = default_val(ty_norm)
                    cell = VarCell(val)
                    env.define(name, cell)
                elif 'in' in qual and self.vertex:
                    location = quals['location']
                    val = self.attrs.get(location, default_val(ty_norm))
                    if len(val.data) < ty_len(ty_norm):
                        val = default_val(ty_norm)
                    env.define(name, VarCell(val))
                    self.declared_ins.append((name, ty_norm))
                elif ('in' in qual or 'varying' in qual) and not self.vertex:
                    val = self.varyings.get(name, default_val(ty_norm))
                    env.define(name, VarCell(val))
                    self.declared_ins.append((name, ty_norm))
                elif 'out' in qual or 'varying' in qual or 'attribute' in qual:
                    cell = VarCell(default_val(ty_norm))
                    env.define(name, cell)
                    if self.vertex:
                        self.declared_outs.append((name, ty_norm, cell))
                else:
                    if 'const' in qual and init is not None:
                        val = self.eval_expr(init)
                        env.define(name, VarCell(val))
                    elif array_expr is not None:
                        size_val = self.eval_expr(array_expr)
                        size = int(size_val.data[0]) if not is_unknown(size_val) else 1
                        size = max(0, min(size, 256))
                        items = [default_val(ty_norm) for _ in range(size)]
                        env.define(name, ArrayCell(ty_norm, items))
                    else:
                        cell = VarCell(default_val(ty_norm))
                        if init is not None:
                            val = self.eval_expr(init)
                            cell.val = self.coerce_assign(val, ty_norm)
                        env.define(name, cell)
        if self.vertex:
            env.define('gl_InstanceID', VarCell(Val('int', [self.instance])))
            env.define('gl_Position', VarCell(default_val('vec4')))
            env.define('gl_PointSize', VarCell(default_val('float')))
        else:
            env.define('gl_FragColor', VarCell(default_val('vec4')))
            env.define('gl_FragData', VarCell(Val('array', [default_val('vec4')])))
            if self.frag_coord is not None:
                env.define('gl_FragCoord', VarCell(self.frag_coord))
            else:
                env.define('gl_FragCoord', VarCell(UNKNOWN))
            env.define('gl_FrontFacing', VarCell(UNKNOWN))
            env.define('gl_PointCoord', VarCell(UNKNOWN))
            for name, ty in self.declared_ins:
                pass

    def coerce_assign(self, val, ty):
        if is_unknown(val):
            return val
        ty = TYPE_ALIASES.get(ty, ty)
        if val.ty == ty:
            return val
        if base_kind(ty) == 'float' and base_kind(val.ty) in ('float', 'int', 'bool'):
            if val.ty.rstrip('234').startswith(('vec',)):
                target = ty
            return construct_val(ty, [val])
        if base_kind(ty) == base_kind(val.ty):
            return val
        return val

    def lookup_expr(self, name):
        cell = self.env.lookup(name)
        if cell is not None:
            return cell.val if isinstance(cell, VarCell) else cell
        if name in BUILTIN_CONSTANTS:
            return Val('int', [s32(BUILTIN_CONSTANTS[name])])
        if name == '__VERSION__':
            return Val('int', [300])
        if name == '__LINE__':
            return UNKNOWN
        if name == 'gl_MaxVaryingVectors':
            return Val('int', [31])
        return UNKNOWN

    def lvalue(self, expr):
        kind = expr[0]
        if kind == 'ident':
            name = expr[1]
            cell = self.env.lookup(name)
            if cell is None:
                raise Unknown('undeclared ' + name)
            if isinstance(cell, VarCell):
                return LRef(lambda: cell.val, lambda v: setattr(cell, 'val', self.check_assign(v)))
            if isinstance(cell, ArrayCell):
                return LRef(lambda: UNKNOWN, lambda v: None)
        if kind == 'index':
            if expr[1][0] == 'ident':
                direct = self.env.lookup(expr[1][1])
                if isinstance(direct, ArrayCell):
                    idx = self.eval_expr(expr[2])
                    if is_unknown(idx):
                        raise Unknown('index unknown')
                    i = int(idx.data[0])
                    if i < 0 or i >= len(direct.items):
                        raise Unknown('array index')
                    return LRef(lambda: direct.items[i], lambda v: direct.items.__setitem__(i, self.check_assign(v)))
            base_ref = self.lvalue(expr[1])
            idx = self.eval_expr(expr[2])
            if is_unknown(idx):
                raise Unknown('index unknown')
            i = int(idx.data[0])
            base = base_ref.get()
            if is_unknown(base):
                raise Unknown('base unknown')
            if base.ty == 'array':
                def getter():
                    return base_ref.get().data[i]
                def setter(v):
                    arr = base_ref.get()
                    arr.data[i] = self.check_assign(v)
                return LRef(getter, setter)
            if base.ty.startswith('vec') or base.ty.startswith('ivec') or base.ty.startswith('bvec'):
                def getter():
                    return make_scalar(base_kind(base.ty), base_ref.get().data[i])
                def setter(v):
                    current = base_ref.get()
                    data = list(current.data)
                    data[i] = v.data[0]
                    base_ref.set(make_vec(base_kind(current.ty), len(data), data))
                return LRef(getter, setter)
            if base.ty.startswith('mat'):
                n = int(base.ty[3:])
                def getter():
                    cur = base_ref.get()
                    return make_vec('float', n, cur.data[i * n:(i + 1) * n])
                def setter(v):
                    cur = base_ref.get()
                    data = list(cur.data)
                    data[i * n:(i + 1) * n] = v.data[:n]
                    base_ref.set(Val(cur.ty, data))
                return LRef(getter, setter)
            raise Unknown('index lvalue')
        if kind == 'field':
            base_ref = self.lvalue(expr[1])
            field = expr[2]
            if len(field) == 1:
                return base_ref
            indices = swizzle_indices(field)
            def getter():
                base = base_ref.get()
                if is_unknown(base):
                    return UNKNOWN
                kind_base = base_kind(base.ty)
                if len(indices) == 1:
                    return make_scalar(kind_base, base.data[indices[0]])
                return make_vec(kind_base, len(indices), [base.data[i] for i in indices])
            def setter(v):
                base = base_ref.get()
                if is_unknown(base):
                    return
                data = list(base.data)
                kind_base = base_kind(base.ty)
                if len(indices) == 1:
                    data[indices[0]] = v.data[0]
                else:
                    for j, idx in enumerate(indices):
                        data[idx] = v.data[j]
                base_ref.set(make_vec(kind_base, len(data), data))
            return LRef(getter, setter)
        raise Unknown('lvalue')

    def check_assign(self, val):
        if is_unknown(val):
            return val
        fcheck(val)
        return val

    def eval_expr(self, expr):
        kind = expr[0]
        if kind == 'int':
            return Val('int', [s32(expr[1])])
        if kind == 'bool':
            return Val('bool', [1 if expr[1] else 0])
        if kind == 'float':
            return fcheck(Val('float', [f32(expr[1])]))
        if kind == 'ident':
            return self.lookup_expr(expr[1])
        if kind == 'unary':
            op = expr[1]
            if op in ('++', '--'):
                ref = self.lvalue(expr[2])
                old = ref.get()
                if is_unknown(old):
                    return UNKNOWN
                delta = make_scalar(base_kind(old.ty), 1 if op == '++' else -1)
                new = apply_binary('+' if op == '++' else '-', old, delta)
                ref.set(new)
                return new
            return apply_unary(op, self.eval_expr(expr[2]))
        if kind == 'post':
            ref = self.lvalue(expr[2])
            old = ref.get()
            if is_unknown(old):
                return UNKNOWN
            op = expr[1]
            delta = make_scalar(base_kind(old.ty), 1 if op == '++' else -1)
            new = apply_binary('+' if op == '++' else '-', old, delta)
            ref.set(new)
            return old
        if kind == 'binary':
            op = expr[1]
            if op in ('&&', '||'):
                left = self.eval_expr(expr[2])
                if is_unknown(left):
                    right = self.eval_expr(expr[3])
                    return UNKNOWN
                lt = truth(left)
                if op == '&&' and not lt:
                    return make_scalar('bool', False)
                if op == '||' and lt:
                    return make_scalar('bool', True)
                right = self.eval_expr(expr[3])
                return make_scalar('bool', truth(right) if not is_unknown(right) else 0)
            left = self.eval_expr(expr[2])
            right = self.eval_expr(expr[3])
            try:
                return apply_binary(op, left, right)
            except Unknown:
                return UNKNOWN
        if kind == 'ternary':
            cond = self.eval_expr(expr[1])
            # scan both branches for compile-time constants already done; runtime only chosen branch
            if is_unknown(cond):
                return UNKNOWN
            chosen = expr[2] if truth(cond) else expr[3]
            return self.eval_expr(chosen)
        if kind == 'comma':
            self.eval_expr(expr[2])
            return self.eval_expr(expr[3])
        if kind == 'assign':
            op = expr[1]
            ref = self.lvalue(expr[2])
            rhs = self.eval_expr(expr[3])
            if op == '=':
                val = self.coerce_assign_known(rhs, ref)
                ref.set(val)
                return val
            old = ref.get()
            if is_unknown(old) or is_unknown(rhs):
                return UNKNOWN
            bin_op = op[:-1]
            try:
                result = apply_binary(bin_op, old, rhs)
            except Unknown:
                return UNKNOWN
            ref.set(result)
            return result
        if kind == 'call':
            return self.eval_call(expr[1], expr[2])
        if kind == 'field':
            base = self.eval_expr(expr[1])
            try:
                return apply_field(base, expr[2])
            except Unknown:
                return UNKNOWN
        if kind == 'index':
            base = self.eval_expr(expr[1])
            idx = self.eval_expr(expr[2])
            if isinstance(base, ArrayCell):
                if is_unknown(idx):
                    return UNKNOWN
                try:
                    return base.items[int(idx.data[0])]
                except Exception:
                    return UNKNOWN
            if not is_unknown(base) and base.ty == 'array':
                if is_unknown(idx):
                    return UNKNOWN
                try:
                    return base.data[int(idx.data[0])]
                except Exception:
                    return UNKNOWN
            try:
                return apply_index(base, idx)
            except Unknown:
                return UNKNOWN
        raise Unknown('expr ' + kind)

    def coerce_assign_known(self, rhs, ref):
        if is_unknown(rhs):
            return rhs
        try:
            old = ref.get()
        except Exception:
            old = UNKNOWN
        if not is_unknown(old) and old.ty != rhs.ty:
            if base_kind(old.ty) == base_kind(rhs.ty):
                return make_vec(base_kind(old.ty), len(rhs.data), rhs.data)
            return construct_val(old.ty, [rhs])
        return rhs

    def eval_call(self, name, arg_exprs):
        tyname = TYPE_ALIASES.get(name, name)
        if tyname in BUILTIN_TYPES and not tyname.startswith('sampler') and tyname != 'void':
            args = [self.eval_expr(arg) for arg in arg_exprs]
            try:
                return construct_val(tyname, args)
            except Unknown:
                return UNKNOWN
        if name in self.prog.functions:
            candidates = self.prog.functions[name]
            for ret_ty, params, body in candidates:
                if body is None or len(params) != len(arg_exprs):
                    continue
                if name in self.call_stack:
                    raise Unknown('recursion')
                self.call_stack.append(name)
                param_cells = []
                out_refs = []
                for (quals, pty, pname, _array), arg_expr in zip(params, arg_exprs):
                    pty = TYPE_ALIASES.get(pty, pty)
                    pqual = quals['qual']
                    if 'out' in pqual or 'inout' in pqual:
                        ref = self.lvalue(arg_expr)
                        param_cells.append((pname, pty, ref))
                    else:
                        val = self.eval_expr(arg_expr)
                        param_cells.append((pname, pty, val))
                self.env.push()
                local_cells = {}
                for pname, pty, data in param_cells:
                    if pname is None:
                        continue
                    if isinstance(data, LRef):
                        if 'inout' in next((q['qual'] for q, _t, n, _a in params if n == pname), set()):
                            cell_val = data.get()
                        else:
                            cell_val = default_val(pty)
                        cell = VarCell(self.coerce_assign(cell_val, pty))
                        local_cells[pname] = (cell, data)
                    else:
                        cell = VarCell(self.coerce_assign(data, pty))
                        local_cells[pname] = (cell, None)
                    self.env.define(pname, cell)
                result = default_val(TYPE_ALIASES.get(ret_ty, ret_ty))
                try:
                    if body is not None:
                        try:
                            self.exec_stmt(body)
                        except ReturnSignal as ret:
                            if ret.value is not None:
                                result = ret.value
                finally:
                    for pname, (cell, ref) in local_cells.items():
                        if ref is not None:
                            ref.set(cell.val)
                    self.env.pop()
                    self.call_stack.pop()
                return result
        args = [self.eval_expr(arg) for arg in arg_exprs]
        try:
            return builtin_call(name, args)
        except Unknown:
            return UNKNOWN

    def exec_stmt(self, stmt):
        kind = stmt[0]
        if kind == 'block':
            self.env.push()
            try:
                for child in stmt[1]:
                    self.exec_stmt(child)
            finally:
                self.env.pop()
        elif kind == 'decl':
            _, ty, quals, decls = stmt
            ty_norm = TYPE_ALIASES.get(ty, ty)
            for name, array_expr, init in decls:
                if array_expr is not None:
                    size_val = self.eval_expr(array_expr)
                    size = int(size_val.data[0]) if not is_unknown(size_val) else 1
                    size = max(0, min(size, 256))
                    self.env.define(name, ArrayCell(ty_norm, [default_val(ty_norm) for _ in range(size)]))
                else:
                    val = default_val(ty_norm)
                    if init is not None:
                        val = self.coerce_assign(self.eval_expr(init), ty_norm)
                    self.env.define(name, VarCell(val))
        elif kind == 'expr':
            self.eval_expr(stmt[1])
        elif kind == 'if':
            cond = self.eval_expr(stmt[1])
            if is_unknown(cond):
                return
            if truth(cond):
                self.exec_stmt(stmt[2])
            elif stmt[3] is not None:
                self.exec_stmt(stmt[3])
        elif kind == 'for':
            _, init, cond, step, body = stmt
            self.env.push()
            try:
                if init is not None:
                    if init[0] == 'decl':
                        self.exec_stmt(init)
                    else:
                        self.eval_expr(init[1])
                count = 0
                while count < 8192:
                    count += 1
                    if cond is not None:
                        cv = self.eval_expr(cond)
                        if is_unknown(cv):
                            break
                        if not truth(cv):
                            break
                    try:
                        self.exec_stmt(body)
                    except ContinueSignal:
                        pass
                    except BreakSignal:
                        break
                    if step is not None:
                        self.eval_expr(step)
            finally:
                self.env.pop()
        elif kind == 'while':
            cond, body = stmt[1], stmt[2]
            count = 0
            while count < 8192:
                count += 1
                cv = self.eval_expr(cond)
                if is_unknown(cv) or not truth(cv):
                    break
                try:
                    self.exec_stmt(body)
                except ContinueSignal:
                    pass
                except BreakSignal:
                    break
        elif kind == 'do':
            body, cond = stmt[1], stmt[2]
            count = 0
            while count < 8192:
                count += 1
                try:
                    self.exec_stmt(body)
                except ContinueSignal:
                    pass
                except BreakSignal:
                    break
                cv = self.eval_expr(cond)
                if is_unknown(cv) or not truth(cv):
                    break
        elif kind == 'return':
            value = self.eval_expr(stmt[1]) if stmt[1] is not None else None
            raise ReturnSignal(value)
        elif kind == 'break':
            raise BreakSignal()
        elif kind == 'continue':
            raise ContinueSignal()
        elif kind == 'discard':
            raise DiscardSignal()

    def run_main(self):
        self.initialize()
        if 'main' not in self.prog.functions:
            raise Unknown('no main')
        body = self.prog.functions['main'][0][2]
        if body is None:
            raise Unknown('no body')
        try:
            self.exec_stmt(body)
        except ReturnSignal:
            pass
        except DiscardSignal:
            return None
        return self


def program_risky_flags(items):
    flags = {'int_op': False, 'risky_literal': False, 'while': False, 'uses_varying_op': False, 'nonfinite_risk': False}

    def walk_expr(expr):
        if expr is None:
            return
        kind = expr[0]
        if kind == 'float':
            v = f32(expr[1])
            if not math.isfinite(v) or (v != 0.0 and (abs(v) < 1e-15 or abs(v) > 1e15)):
                flags['risky_literal'] = True
        elif kind == 'unary':
            walk_expr(expr[2])
        elif kind == 'post':
            walk_expr(expr[2])
        elif kind == 'binary':
            if expr[1] in ('/', '%', '<<', '>>'):
                flags['int_op'] = True
            if expr[1] in ('/',):
                flags['nonfinite_risk'] = True
            walk_expr(expr[2]); walk_expr(expr[3])
        elif kind == 'assign':
            if expr[1] in ('/=', '%=', '<<=', '>>='):
                flags['int_op'] = True
            if expr[1] in ('/=',):
                flags['nonfinite_risk'] = True
            walk_expr(expr[2]); walk_expr(expr[3])
        elif kind == 'ternary':
            walk_expr(expr[1]); walk_expr(expr[2]); walk_expr(expr[3])
        elif kind == 'comma':
            walk_expr(expr[2]); walk_expr(expr[3])
        elif kind == 'call':
            if expr[1] in ('pow', 'exp', 'exp2', 'inversesqrt'):
                flags['nonfinite_risk'] = True
            for arg in expr[2]:
                walk_expr(arg)
        elif kind == 'field':
            walk_expr(expr[1])
        elif kind == 'index':
            walk_expr(expr[1]); walk_expr(expr[2])

    def walk_stmt(stmt):
        if stmt is None:
            return
        kind = stmt[0]
        if kind == 'block':
            for c in stmt[1]:
                walk_stmt(c)
        elif kind == 'decl':
            for _n, arr, init in stmt[3]:
                walk_expr(arr); walk_expr(init)
        elif kind == 'expr':
            walk_expr(stmt[1])
        elif kind == 'if':
            walk_expr(stmt[1]); walk_stmt(stmt[2]); walk_stmt(stmt[3])
        elif kind == 'for':
            walk_stmt(stmt[1]); walk_expr(stmt[2]); walk_expr(stmt[3]); walk_stmt(stmt[4])
        elif kind == 'while':
            flags['while'] = True; walk_expr(stmt[1]); walk_stmt(stmt[2])
        elif kind == 'do':
            flags['while'] = True; walk_stmt(stmt[1]); walk_expr(stmt[2])
        elif kind == 'return':
            walk_expr(stmt[1])

    for item in items:
        if item[0] == 'decl':
            for _n, arr, init in item[3]:
                walk_expr(arr); walk_expr(init)
        elif item[0] == 'func':
            walk_stmt(item[4])
    return flags


def parse_uniform_decls(items):
    decls = []
    for item in items:
        if item[0] != 'decl':
            continue
        ty, quals, decls_list = item[1], item[2], item[3]
        if 'uniform' in quals['qual']:
            ty_norm = TYPE_ALIASES.get(ty, ty)
            for name, array_expr, _init in decls_list:
                decls.append((name, ty_norm))
    return decls


def uniform_kind_matches(kind, ty, values):
    ty = TYPE_ALIASES.get(ty, ty)
    if kind == 'm2':
        return ty == 'mat2' and len(values) == 4
    if kind[0] == 'f':
        count = int(kind[1])
        if ty in ('float', 'bool'):
            return count == 1
        m = re.fullmatch(r'(?:vec|bvec)(\d)', ty)
        return bool(m) and int(m.group(1)) == count
    count = int(kind[1])
    if ty in ('int', 'bool') or ty.startswith('sampler'):
        if count != 1:
            return False
        if ty.startswith('sampler'):
            v = js_to_i32(values[0])
            return 0 <= v < 64
        return True
    m = re.fullmatch(r'(?:ivec|bvec)(\d)', ty)
    return bool(m) and int(m.group(1)) == count


def uniform_refusal(items_vs, items_fs, spec, entries):
    if not entries:
        return False
    vs_used = StageProgram(items_vs, True).used if items_vs is not None else set()
    fs_used = StageProgram(items_fs, False).used if items_fs is not None else set()
    decls = {}
    if items_vs is not None:
        for name, ty in parse_uniform_decls(items_vs):
            decls.setdefault(name, []).append((ty, name in vs_used))
    if items_fs is not None:
        for name, ty in parse_uniform_decls(items_fs):
            decls.setdefault(name, []).append((ty, name in fs_used))
    for kind, name, parts in entries:
        if name not in decls:
            continue
        active = any(used for _ty, used in decls[name])
        if not active:
            continue
        values = [parse_number(part) for part in parts]
        for ty, _used in decls[name]:
            if not uniform_kind_matches(kind, ty, values):
                return True
    return False


def uniform_float_inputs(entries):
    values = []
    for kind, name, parts in entries:
        if kind[0] == 'f' or kind == 'm2':
            for part in parts:
                values.append(f32(parse_number(part)))
    return values


def fetched_attribute_values(fields):
    rows = fetched_rows(fields)
    result = {}
    for attr_index, layout in enumerate(fields['layouts']):
        attr_rows = rows.get(attr_index, set())
        component_values = []
        for row in sorted(attr_rows):
            bits = list(fetched_component_bits(fields['buffer'], layout, row))
            values = [struct.unpack('<f', struct.pack('<I', b))[0] for b in bits]
            component_values.append((row, values))
        result[layout[0]] = (layout, attr_rows)
    return result


def attr_bits_for_location(fields, location):
    for layout in fields['layouts']:
        if layout[0] == location:
            return layout
    return None


def fetch_location_value(fields, layout, row):
    _loc, size, stride, offset, _divisor = layout
    stride = stride if stride else size * 4
    start = row * stride + offset
    values = [0.0, 0.0, 0.0, 1.0]
    for component in range(size):
        pos = start + component * 4
        if pos < len(fields['buffer']):
            chunk = fields['buffer'][pos:pos + 4]
            chunk = chunk + b'\x00' * (4 - len(chunk))
            bits = struct.unpack('<I', chunk)[0]
            values[component] = struct.unpack('<f', struct.pack('<I', bits))[0]
        else:
            values[component] = 0.0
    return values[:size] + [0.0] * (4 - size)


def input_risky_flags(fields, entries):
    risky = False
    for values in uniform_float_inputs(entries):
        if not math.isfinite(values) or (values != 0.0 and (abs(values) < 1e-15 or abs(values) > 1e15)):
            risky = True
    rows = fetched_rows(fields)
    for attr_index, attr_rows in rows.items():
        layout = fields['layouts'][attr_index]
        for row in attr_rows:
            for bits in fetched_component_bits(fields['buffer'], layout, row):
                value = struct.unpack('<f', struct.pack('<I', bits))[0]
                if not math.isfinite(value) or (value != 0.0 and (abs(value) < 1e-15 or abs(value) > 1e15)):
                    risky = True
    return risky


def fetch_vertex_locations(fields, row):
    locations = {}
    for layout in fields['layouts']:
        location, size, _stride, _offset, divisor = layout
        if divisor > 0:
            continue
        locations[location] = fetch_location_value(fields, layout, row)
    return locations


def fetch_instance_locations(fields, row, instance):
    locations = {}
    for layout in fields['layouts']:
        location, size, _stride, _offset, divisor = layout
        attr_row = instance // divisor if divisor > 0 else row
        locations[location] = fetch_location_value(fields, layout, attr_row)
    return locations


def draw_vertex_rows(fields):
    if fields['indices']:
        sentinel = 255 if fields['index_type'] == 0 else 65535
        rows = sorted({index for index in fields['indices'] if index != sentinel})
    else:
        rows = list(range(fields['vertex_count']))
    return rows


def find_stage_ins(items, qualifiers):
    result = []
    for item in items:
        if item[0] != 'decl':
            continue
        ty, quals, decls_list = item[1], item[2], item[3]
        if qualifiers & quals['qual']:
            for name, array_expr, _init in decls_list:
                result.append((name, TYPE_ALIASES.get(ty, ty), quals.get('location')))
    return result


def interpolate_component(vals, weights):
    total = f32(0.0)
    for val, weight in zip(vals, weights):
        total = f32(total + f32(f32(val) * f32(weight)))
    return total


def triangle_pixels(positions, width=16, height=16):
    # positions: list of Val vec4 clip coordinates
    pts = []
    for pos in positions:
        if is_unknown(pos) or len(pos.data) < 4:
            return []
        w = f32(pos.data[3])
        if w == 0.0:
            return []
        x = f32(f32(pos.data[0]) / w)
        y = f32(f32(pos.data[1]) / w)
        pts.append((x, y, w))
    (x0, y0, _w0), (x1, y1, _w1), (x2, y2, _w2) = pts
    area = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0)
    if area == 0.0:
        return []
    out = []
    for py in range(height):
        for px in range(width):
            ndc_x = ((px + 0.5) / width) * 2.0 - 1.0
            ndc_y = ((py + 0.5) / height) * 2.0 - 1.0
            w0 = ((x1 - ndc_x) * (y2 - ndc_y) - (x2 - ndc_x) * (y1 - ndc_y)) / area
            w1 = ((x2 - ndc_x) * (y0 - ndc_y) - (x0 - ndc_x) * (y2 - ndc_y)) / area
            w2 = 1.0 - w0 - w1
            if w0 >= -1e-6 and w1 >= -1e-6 and w2 >= -1e-6:
                out.append((px, py, [w0, w1, w2]))
    return out


def evaluate_vertex_values(items, fields, entries, uniforms, fragment_in_names, instance):
    prog = StageProgram(items, True)
    attrs_in = find_stage_ins(items, {'in', 'attribute'})
    rows = draw_vertex_rows(fields)
    vertices = {}
    for row in rows:
        locations = {}
        for name, ty, location in attrs_in:
            if location is None:
                continue
            layout = None
            for lay in fields['layouts']:
                if lay[0] == location:
                    layout = lay
                    break
            if layout is None:
                locations[location] = default_val(ty)
            else:
                attr_row = instance // layout[4] if layout[4] > 0 else row
                vals = fetch_location_value(fields, layout, attr_row)
                if ty in ('float', 'vec2', 'vec3', 'vec4'):
                    locations[location] = make_vec('float', ty_len(ty), vals[:ty_len(ty)])
                else:
                    locations[location] = default_val(ty)
        interp = Interpreter(items, True, uniforms, attrs=locations, instance=instance)
        interp.run_main()
        pos_cell = interp.env.lookup('gl_Position')
        pos = pos_cell.val if pos_cell is not None else UNKNOWN
        if is_unknown(pos) or len(pos.data) != 4:
            pos = default_val('vec4')
        if not all(math.isfinite(v) for v in pos.data):
            raise SeamRefusal('non-finite clip')
        if any(is_subnormal_bits(f32_bits(v)) for v in pos.data):
            raise SeamRefusal('float subnormal')
        varyings = {}
        for name, ty, cell in interp.declared_outs:
            if name in fragment_in_names:
                val = cell.val
                if not is_unknown(val):
                    for component in val.data:
                        if base_kind(val.ty) == 'float' and is_subnormal_bits(f32_bits(component)):
                            raise SeamRefusal('varying subnormal')
                varyings[name] = val
        point_size = interp.lookup_expr('gl_PointSize')
        if not is_unknown(point_size):
            for component in point_size.data:
                if is_subnormal_bits(f32_bits(component)):
                    raise SeamRefusal('float subnormal')
        vertices[row] = (pos, varyings)
    return vertices


def run_runtime_checks(fields, items_vs, items_fs, entries, uniforms, flags_vs, flags_fs, input_risky):
    fragment_in = find_stage_ins(items_fs, {'in', 'varying'})
    fs_used = StageProgram(items_fs, False).used
    fragment_used_in = []
    for name, ty, _loc in fragment_in:
        if name in fs_used:
            fragment_used_in.append((name, ty))
    fragment_in_names = set(name for name, _ty in fragment_used_in)
    vertex_risk = (input_risky or flags_vs['risky_literal'] or flags_vs['int_op']
                   or flags_vs['while'] or flags_vs['nonfinite_risk'])
    vertices = None
    if vertex_risk:
        for instance in range(fields['instances']):
            vertices_inst = evaluate_vertex_values(items_vs, fields, entries, uniforms, fragment_in_names, instance)
            if vertices is None:
                vertices = vertices_inst
        if fields['instances'] == 0:
            vertices = {}
    fragment_risky = (flags_fs['risky_literal'] or flags_fs['int_op'] or flags_fs['while']
                      or flags_fs['nonfinite_risk'] or input_risky or (vertex_risk and fragment_used_in))
    if fragment_risky:
        abstract_varyings = {name: UNKNOWN for name, _ty in fragment_used_in}
        interp = Interpreter(items_fs, False, uniforms, varyings=abstract_varyings)
        try:
            interp.run_main()
        except Unknown:
            pass
        out = interp.env.lookup('gl_FragColor')
        if out is not None and not is_unknown(out.val):
            if any(is_subnormal_bits(f32_bits(v)) for v in out.val.data):
                raise SeamRefusal('float subnormal')
        need_pixels = False
        tiny_varying = False
        if fragment_used_in:
            if vertices is None:
                vertices = {}
                for instance in range(fields['instances']):
                    vertices_inst = evaluate_vertex_values(items_vs, fields, entries, uniforms, fragment_in_names, instance)
                    if instance == 0:
                        vertices = vertices_inst
            for _row, (_pos, varyings) in vertices.items():
                for name, _ty in fragment_used_in:
                    val = varyings.get(name, UNKNOWN)
                    if not is_unknown(val):
                        for v in val.data:
                            if base_kind(val.ty) == 'float':
                                if is_subnormal_bits(f32_bits(v)):
                                    raise SeamRefusal('varying subnormal')
                                if v != 0.0 and abs(v) < 1e-15:
                                    tiny_varying = True
                            if not math.isfinite(v):
                                tiny_varying = True
            if tiny_varying:
                need_pixels = True
            if flags_fs['risky_literal']:
                need_pixels = True
            if flags_fs['int_op'] and fragment_used_in:
                need_pixels = True
        if need_pixels and fragment_used_in and fields['instances'] > 0:
            check_fragment_pixels(fields, items_vs, items_fs, entries, uniforms, fragment_used_in)


def check_fragment_pixels(fields, items_vs, items_fs, entries, uniforms, fragment_used_in):
    topology = fields['topology']
    if fields['indices']:
        sentinel = 255 if fields['index_type'] == 0 else 65535
        segments = []
        current = []
        for idx in fields['indices']:
            if idx == sentinel:
                if current:
                    segments.append(current)
                    current = []
            else:
                current.append(idx)
        if current:
            segments.append(current)
    elif fields['vertex_count'] > 0:
        segments = [list(range(fields['vertex_count']))]
    else:
        segments = []

    def triangles(seq):
        if topology == 4:
            for i in range(0, len(seq) - 2, 3):
                yield [seq[i], seq[i + 1], seq[i + 2]]
        elif topology == 5:
            for i in range(len(seq) - 2):
                a, b, c = seq[i], seq[i + 1], seq[i + 2]
                yield [a, b, c] if i % 2 == 0 else [a, c, b]
        elif topology == 6 and len(seq) >= 3:
            for i in range(1, len(seq) - 1):
                yield [seq[0], seq[i], seq[i + 1]]

    fragment_in_names = {name for name, _ty in fragment_used_in}
    for instance in range(fields['instances']):
        inst_vertices = evaluate_vertex_values(items_vs, fields, entries, uniforms, fragment_in_names, instance)
        for seq in segments:
            for tri in triangles(seq):
                tri_vertices = []
                for row in tri:
                    v = inst_vertices.get(row)
                    if v is None:
                        break
                    tri_vertices.append(v)
                if len(tri_vertices) != 3:
                    continue
                positions = [item[0] for item in tri_vertices]
                pixels = triangle_pixels(positions)
                for px, py, weights in pixels:
                    wvals = [f32(1.0 / item[0].data[3]) if item[0].data[3] != 0 else 0.0 for item in tri_vertices]
                    persp = [f32(weights[i] * wvals[i]) for i in range(3)]
                    total = f32(persp[0] + persp[1] + persp[2])
                    if total == 0:
                        continue
                    persp = [f32(p / total) for p in persp]
                    varys = {}
                    for name, ty in fragment_used_in:
                        vals = []
                        for item in tri_vertices:
                            v = item[1].get(name, default_val(ty))
                            vals.append(v)
                        if any(is_unknown(v) for v in vals):
                            varys[name] = UNKNOWN
                            continue
                        if ty in ('float', 'vec2', 'vec3', 'vec4'):
                            data = []
                            for comp in range(ty_len(ty)):
                                data.append(interpolate_component([v.data[comp] for v in vals], persp))
                            val = make_vec('float', len(data), data)
                            for component in val.data:
                                if is_subnormal_bits(f32_bits(component)):
                                    raise SeamRefusal('varying interpolation subnormal')
                            varys[name] = val
                        else:
                            varys[name] = vals[0]
                    interp = Interpreter(items_fs, False, uniforms, varyings=varys)
                    try:
                        interp.run_main()
                    except Unknown:
                        continue
                    out = interp.env.lookup('gl_FragColor')
                    if out is not None and not is_unknown(out.val):
                        if any(is_subnormal_bits(f32_bits(v)) for v in out.val.data):
                            raise SeamRefusal('float subnormal')


def parse_number_float(text):
    return parse_number(text)


OUTSIDE_SUBSET_IDENTS = {
    'uint', 'uvec2', 'uvec3', 'uvec4',
    'switch', 'case', 'default',
    'centroid', 'flat', 'smooth', 'noperspective',
    'attribute', 'varying',
    'gl_FragColor', 'gl_FragData', 'gl_MaxVaryingVectors',
    'gl_VertexID', 'gl_FragDepth',
    'textureProj', 'textureLod', 'textureGrad', 'textureOffset', 'textureSize', 'textureQueryLod',
    'sampler3D', 'sampler2DArray', 'sampler2DShadow', 'samplerCubeShadow', 'sampler2DArrayShadow',
    'isampler2D', 'isampler3D', 'isamplerCube', 'isampler2DArray',
    'usampler2D', 'usampler3D', 'usamplerCube', 'usampler2DArray',
}
REMOVED_FUNCTION_NAMES = {
    'texture2D', 'textureCube', 'texture2DProj', 'texture2DLod', 'textureCubeLod',
    'texture2DProjLod', 'textureCubeLodEXT',
}


def outside_subset_source(source: str) -> bool:
    try:
        tokens = tokenize(strip_version(source))
    except Unknown:
        return False
    for index, token in enumerate(tokens):
        if token == '#':
            return True
        if token in OUTSIDE_SUBSET_IDENTS:
            return True
        if token in ('u', 'U') and index > 0 and re.fullmatch(r'0[xX][0-9a-fA-F]+|(?:\d+\.\d*|\.\d+|\d+)(?:[eE][+-]?\d+)?', tokens[index - 1]):
            return True
        m = re.fullmatch(r'mat([234])x([234])', token)
        if m and m.group(1) != m.group(2):
            return True
    return False


def removed_function_refusal(items) -> bool:
    return any(item[0] == 'func' and item[2] in REMOVED_FUNCTION_NAMES for item in items)


def fragment_interface_refusal(items) -> bool:
    outs = []
    for item in items:
        if item[0] == 'decl' and 'out' in item[2]['qual']:
            outs.append(item)
    if len(outs) != 1:
        return True
    ty = TYPE_ALIASES.get(outs[0][1], outs[0][1])
    return ty != 'vec4'


def declared_refusal(request: bytes) -> bool:
    try:
        fields = parse_wire(request)
    except (ValueError, UnicodeDecodeError):
        return False
    try:
        for source in (fields['vs'], fields['fs']):
            if '\\\n' in source or '\\\r\n' in source:
                return True
            if outside_subset_source(source):
                return True
        if has_subnormal_inputs(fields):
            return True
        entries = parse_uniform_spec(fields['uniform_spec'])
        items_vs = None
        items_fs = None
        try:
            items_vs = parse_source(fields['vs'])
        except (Unknown, RecursionError):
            items_vs = None
        try:
            items_fs = parse_source(fields['fs'])
        except (Unknown, RecursionError):
            items_fs = None
        if items_vs is None or items_fs is None:
            return False
        if fragment_interface_refusal(items_fs):
            return True
        if removed_function_refusal(items_vs) or removed_function_refusal(items_fs):
            return True
        if uniform_refusal(items_vs, items_fs, fields['uniform_spec'], entries):
            return True
        try:
            scan_const_program(items_vs)
            scan_const_program(items_fs)
        except SeamRefusal:
            return True
        flags_vs = program_risky_flags(items_vs)
        flags_fs = program_risky_flags(items_fs)
        if flags_vs['while'] or flags_fs['while']:
            return True
        uniforms, _kinds = gather_uniform_values(entries)
        input_risky = input_risky_flags(fields, entries)
        try:
            run_runtime_checks(fields, items_vs, items_fs, entries, uniforms, flags_vs, flags_fs, input_risky)
        except SeamRefusal:
            return True
        except (Unknown, RecursionError, IndexError, ValueError, ZeroDivisionError, OverflowError):
            return False
        return False
    except SeamRefusal:
        return True
    except Exception:
        return False
