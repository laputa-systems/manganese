import math
import re
import struct


class SeamRefusal(Exception):
    pass


class Unknown(Exception):
    pass


class InvalidProgram(Exception):
    pass


class SeamUnsupported(Exception):
    pass


_F32 = struct.Struct('<f')
_U32 = struct.Struct('<I')
_F32_PACK = _F32.pack
_F32_UNPACK = _F32.unpack
_U32_PACK = _U32.pack
_U32_UNPACK = _U32.unpack
MIN_NORMAL32 = 1.1754943508222875e-38


def f32(value: float, _pack=_F32_PACK, _unpack=_F32_UNPACK) -> float:
    try:
        return _unpack(_pack(value))[0]
    except OverflowError:
        return math.copysign(math.inf, value)


def f32_bits(value: float, _pack=_U32_PACK, _unpack=_U32_UNPACK) -> int:
    return _unpack(_F32_PACK(f32(value)))[0]


def is_subnormal_bits(bits: int) -> bool:
    return bits & 0x7F800000 == 0 and bits & 0x007FFFFF != 0


_BASE_KIND_CACHE = {}
_TYLEN_CACHE = {}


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
    '__VERSION__': 300, '__FILE__': 0, 'GL_ES': 1, 'GL_FRAGMENT_PRECISION_HIGH': 1,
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


class StructVal:
    __slots__ = ('ty', 'fields')

    def __init__(self, name, fields):
        self.ty = 'struct:' + name
        self.fields = fields

    def __repr__(self):
        return f'{self.ty}:{self.fields}'


class ArrayVal:
    __slots__ = ('ty', 'elem_ty', 'items')

    def __init__(self, elem_ty, items):
        self.ty = 'array'
        self.elem_ty = elem_ty
        self.items = list(items)

    def __repr__(self):
        return f'array[{len(self.items)}]:{self.items}'


UNKNOWN = Val('unknown', [])
ZERO_VEC4 = Val('vec4', [0.0, 0.0, 0.0, 0.0])
ONE_FLOAT = Val('float', [1.0])
GL_DEPTH_RANGE_VALUE = StructVal('gl_DepthRangeParameters', {
    'near': Val('float', [0.0]),
    'far': Val('float', [1.0]),
    'diff': Val('float', [1.0]),
})


def is_unknown(val):
    if val is None or val is UNKNOWN:
        return True
    return isinstance(val, Val) and val.ty == 'unknown'


def base_kind(ty):
    kind = _BASE_KIND_CACHE.get(ty)
    if kind is not None:
        return kind
    if ty.startswith('struct:'):
        kind = 'struct'
    elif ty == 'array':
        kind = 'array'
    elif ty in ('float',) or ty.startswith('vec') or ty.startswith('mat'):
        kind = 'float'
    elif ty in ('int',) or ty.startswith('ivec'):
        kind = 'int'
    elif ty in ('bool',) or ty.startswith('bvec'):
        kind = 'bool'
    else:
        kind = ty
    _BASE_KIND_CACHE[ty] = kind
    return kind


def clone_value(val):
    if is_unknown(val):
        return val
    if isinstance(val, StructVal):
        return StructVal(val.ty.split(':', 1)[1], {k: clone_value(v) for k, v in val.fields.items()})
    if isinstance(val, ArrayVal):
        return ArrayVal(val.elem_ty, [clone_value(v) for v in val.items])
    return Val(val.ty, list(val.data))


def ty_len(ty):
    n = _TYLEN_CACHE.get(ty)
    if n is not None:
        return n
    if ty.startswith('mat') and len(ty) == 4 and ty[3:].isdigit():
        n = int(ty[3:]) ** 2
    elif ty in ('float', 'int', 'bool'):
        n = 1
    elif len(ty) in (4, 5) and (ty.startswith('vec') or ty.startswith('ivec') or ty.startswith('bvec')):
        n = int(ty[-1])
    else:
        n = 1
    _TYLEN_CACHE[ty] = n
    return n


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
        ty = _TYLEN_CACHE.get(('ivec', n))
        if ty is None:
            ty = 'int' if n == 1 else f'ivec{n}'
            _TYLEN_CACHE[('ivec', n)] = ty
    elif kind == 'bool':
        ty = _TYLEN_CACHE.get(('bvec', n))
        if ty is None:
            ty = 'bool' if n == 1 else f'bvec{n}'
            _TYLEN_CACHE[('bvec', n)] = ty
    else:
        ty = _TYLEN_CACHE.get(('vec', n))
        if ty is None:
            ty = 'float' if n == 1 else f'vec{n}'
            _TYLEN_CACHE[('vec', n)] = ty
    return Val(ty, data)


def fcheck(val):
    if val is None or val is UNKNOWN:
        return val
    cls = val.__class__
    if cls is Val:
        ty = val.ty
        if ty == 'unknown':
            return val
        if ty == 'float' or ty == 'mat2' or ty == 'mat3' or ty == 'mat4' or ty.startswith('vec'):
            for value in val.data:
                if value != 0.0 and -MIN_NORMAL32 < value < MIN_NORMAL32:
                    raise SeamRefusal('float subnormal')
        return val
    if cls is StructVal:
        for value in val.fields.values():
            fcheck(value)
        return val
    if cls is ArrayVal:
        for value in val.items:
            fcheck(value)
        return val
    return val


def has_nonfinite(val):
    if val is None or val is UNKNOWN:
        return False
    if isinstance(val, Val):
        ty = val.ty
        if ty == 'float' or ty.startswith('vec') or ty.startswith('mat'):
            for v in val.data:
                if not math.isfinite(v):
                    return True
        return False
    if isinstance(val, StructVal):
        return any(has_nonfinite(v) for v in val.fields.values())
    if isinstance(val, ArrayVal):
        return any(has_nonfinite(v) for v in val.items)
    return False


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


def value_equals(a, b):
    if isinstance(a, StructVal) and isinstance(b, StructVal):
        if a.ty != b.ty or a.fields.keys() != b.fields.keys():
            return False
        return all(value_equals(a.fields[k], b.fields[k]) for k in a.fields)
    if isinstance(a, ArrayVal) and isinstance(b, ArrayVal):
        return len(a.items) == len(b.items) and all(value_equals(x, y) for x, y in zip(a.items, b.items))
    if isinstance(a, Val) and isinstance(b, Val):
        if a.ty != b.ty or len(a.data) != len(b.data):
            return False
        if base_kind(a.ty) == 'bool':
            return all(bool(x) == bool(y) for x, y in zip(a.data, b.data))
        return all(x == y for x, y in zip(a.data, b.data))
    return False


def apply_unary(op, val):
    if is_unknown(val):
        return UNKNOWN
    if isinstance(val, (StructVal, ArrayVal)):
        raise Unknown('unary aggregate')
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
    if isinstance(a, (StructVal, ArrayVal)) or isinstance(b, (StructVal, ArrayVal)):
        if op in ('==', '!='):
            if a.ty != b.ty:
                raise Unknown('eqtype')
            eq = value_equals(a, b)
            return make_scalar('bool', eq if op == '==' else not eq)
        raise Unknown('aggregate op')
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
        ka = base_kind(a.ty)
        kb = base_kind(b.ty)
        if ka == 'float' or kb == 'float':
            if ka != 'float' or kb != 'float':
                raise Unknown('mixed')
            if a.ty[0] == 'm' or b.ty[0] == 'm':
                return matrix_float_op(op, a, b)
            ad = a.data; bd = b.data
            la = len(ad); lb = len(bd)
            if la == 1 and lb == 1:
                x = ad[0]; y = bd[0]
                if op == '+':
                    r = x + y
                elif op == '-':
                    r = x - y
                elif op == '*':
                    r = x * y
                else:
                    if y == 0.0:
                        r = math.nan if (x == 0.0 or math.isnan(x)) else math.copysign(math.inf, x) * math.copysign(1.0, y)
                    else:
                        r = x / y
                return fcheck(Val('float', [f32(r)]))
            if not (la == lb or la == 1 or lb == 1):
                raise Unknown('shape')
            n = la if la > lb else lb
            out = []
            if op == '+':
                for i in range(n):
                    out.append(f32((ad[0] if la == 1 else ad[i]) + (bd[0] if lb == 1 else bd[i])))
            elif op == '-':
                for i in range(n):
                    out.append(f32((ad[0] if la == 1 else ad[i]) - (bd[0] if lb == 1 else bd[i])))
            elif op == '*':
                for i in range(n):
                    out.append(f32((ad[0] if la == 1 else ad[i]) * (bd[0] if lb == 1 else bd[i])))
            else:
                for i in range(n):
                    x = ad[0] if la == 1 else ad[i]
                    y = bd[0] if lb == 1 else bd[i]
                    if y == 0.0:
                        r = math.nan if (x == 0.0 or math.isnan(x)) else math.copysign(math.inf, x) * math.copysign(1.0, y)
                    else:
                        r = x / y
                    out.append(f32(r))
            return fcheck(make_vec('float', n, out))
        if ka == 'int' and kb == 'int':
            ad = a.data; bd = b.data
            la = len(ad); lb = len(bd)
            if la == 1 and lb == 1:
                r = int_checked_binary('/', ad[0], bd[0]) if op == '/' else int_binary(op, ad[0], bd[0])
                return Val('int', [r])
            if not (la == lb or la == 1 or lb == 1):
                raise Unknown('shape')
            n = la if la > lb else lb
            out = []
            for i in range(n):
                x = ad[0] if la == 1 else ad[i]
                y = bd[0] if lb == 1 else bd[i]
                out.append(int_checked_binary('/', x, y) if op == '/' else int_binary(op, x, y))
            return make_vec('int', n, out)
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


def f32_recip(value):
    value = f32(value)
    if math.isnan(value):
        return math.nan
    if value == 0.0:
        return math.copysign(math.inf, value)
    return f32(1.0 / value)


def f32_dot_product(a, b):
    total = f32(f32(a[0]) * f32(b[0]))
    for i in range(1, len(a)):
        total = f32(f32(f32(a[i]) * f32(b[i])) + total)
    return total


def matrix_float_op(op, a, b):
    if op == '*' and a.ty.startswith('mat') and b.ty.startswith('mat'):
        n = int(a.ty[3:])
        m = int(b.ty[3:])
        if n != m:
            raise Unknown('matmul')
        out = [0.0] * (n * n)
        for col in range(n):
            for row in range(n):
                out[col * n + row] = f32_dot_product(
                    [a.data[k * n + row] for k in range(n)],
                    [b.data[col * n + k] for k in range(n)],
                )
        return fcheck(Val(f'mat{n}', out))
    if op == '*' and a.ty.startswith('mat') and b.ty.startswith('vec'):
        n = int(a.ty[3:])
        if len(b.data) != n:
            raise Unknown('matvec')
        out = [0.0] * n
        for row in range(n):
            out[row] = f32_dot_product(
                [a.data[k * n + row] for k in range(n)],
                b.data,
            )
        return fcheck(make_vec('float', n, out))
    if op == '*' and a.ty.startswith('vec') and b.ty.startswith('mat'):
        n = int(b.ty[3:])
        if len(a.data) != n:
            raise Unknown('vecmat')
        out = [0.0] * n
        for col in range(n):
            out[col] = f32_dot_product(
                a.data,
                [b.data[col * n + k] for k in range(n)],
            )
        return fcheck(make_vec('float', n, out))
    if a.ty.startswith('mat') and b.ty.startswith('mat'):
        if a.ty != b.ty:
            raise Unknown('mat shape')
        out = [f32(float_binary(op, x, y)) for x, y in zip(a.data, b.data)]
        return fcheck(Val(a.ty, out))
    if a.ty.startswith('mat') or b.ty.startswith('mat'):
        mat_is_a = a.ty.startswith('mat')
        mat = a if mat_is_a else b
        other = b if mat_is_a else a
        if len(other.data) == 1 and base_kind(other.ty) == 'float':
            out = []
            if op == '/' and mat_is_a:
                inv = f32_recip(other.data[0])
                for x in mat.data:
                    out.append(f32(f32(x) * inv))
            else:
                for x in mat.data:
                    if mat_is_a:
                        out.append(float_binary(op, x, other.data[0]))
                    else:
                        out.append(float_binary(op, other.data[0], x))
            return fcheck(Val(mat.ty, [f32(v) for v in out]))
    raise Unknown('mat')

def swizzle_indices(mask):
    sets = ['xyzw', 'rgba', 'stpq']
    for alphabet in sets:
        if all(c in alphabet for c in mask):
            return [alphabet.index(c) for c in mask]
    raise Unknown('swizzle')


def apply_field(val, field, structs=None):
    if is_unknown(val):
        return UNKNOWN
    if isinstance(val, StructVal):
        if field not in val.fields:
            raise Unknown('field')
        return val.fields[field]
    if isinstance(val, ArrayVal):
        raise Unknown('field on array')
    if val.ty in ('float', 'int', 'bool'):
        raise Unknown('field on scalar')
    if val.ty.startswith('vec') or val.ty.startswith('ivec') or val.ty.startswith('bvec'):
        indices = swizzle_indices(field)
        if any(i >= len(val.data) for i in indices):
            raise Unknown('swizzle range')
        kind = base_kind(val.ty)
        if len(indices) == 1:
            return make_scalar(kind, val.data[indices[0]])
        return make_vec(kind, len(indices), [val.data[i] for i in indices])
    raise Unknown('field')


def apply_index(base, idx, structs=None):
    if is_unknown(base) or is_unknown(idx):
        return UNKNOWN
    if isinstance(base, ArrayVal):
        i = int(idx.data[0])
        if i < 0 or i >= len(base.items):
            raise Unknown('array index')
        return base.items[i]
    if isinstance(base, StructVal):
        raise Unknown('index struct')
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
            if math.isnan(value):
                return 0
            if math.isinf(value):
                return 2147483647 if value > 0 else -2147483648
            return s32(max(-2147483648, min(2147483647, int(math.trunc(value)))))
        if src_kind == 'bool':
            return 1 if raw else 0
    if dst_kind == 'bool':
        if src_kind == 'float':
            return 0 if raw == 0.0 else 1
        if src_kind == 'int':
            return 1 if raw != 0 else 0
    raise Unknown('convert')


def construct_val(ty, args, structs=None):
    if any(is_unknown(a) for a in args):
        return UNKNOWN
    ty = TYPE_ALIASES.get(ty, ty)
    struct_name = None
    if ty.startswith('struct:'):
        struct_name = ty.split(':', 1)[1]
    elif structs is not None and ty in structs:
        struct_name = ty
    if struct_name is not None:
        if structs is None or struct_name not in structs:
            raise SeamUnsupported('unknown struct ' + struct_name)
        fields = structs[struct_name]
        if len(args) != len(fields):
            raise Unknown('struct ctor count')
        out = {}
        for (fname, fty, alen), arg in zip(fields, args):
            if alen is not None:
                if not isinstance(arg, ArrayVal) or len(arg.items) != alen:
                    raise Unknown('struct array field')
                out[fname] = arg
            else:
                if isinstance(arg, (StructVal, ArrayVal)) or arg.ty != fty:
                    if isinstance(arg, StructVal) and arg.ty == fty:
                        pass
                    else:
                        raise Unknown('struct field type')
                out[fname] = arg
        return fcheck(StructVal(struct_name, out))
    if isinstance(args[0] if args else None, (StructVal, ArrayVal)) or any(isinstance(a, (StructVal, ArrayVal)) for a in args):
        raise Unknown('aggregate ctor')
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
    if ty == 'float' or ty == 'vec2' or ty == 'vec3' or ty == 'vec4':
        n = ty_len(ty)
        if not args:
            raise Unknown('ctor empty')
        if len(args) == 1 and len(args[0].data) == 1:
            arg = args[0]
            raw = arg.data[0]
            if arg.ty == 'float':
                conv = raw
            elif arg.ty == 'int':
                conv = f32(float(s32(raw)))
            else:
                conv = 1.0 if raw else 0.0
            return fcheck(make_vec('float', n, [conv] * n))
        vals = []
        for arg in args:
            aty = arg.ty
            if aty == 'float' or aty == 'vec2' or aty == 'vec3' or aty == 'vec4':
                vals.extend(arg.data)
            elif aty == 'int' or aty == 'ivec2' or aty == 'ivec3' or aty == 'ivec4':
                for v in arg.data:
                    vals.append(f32(float(s32(v))))
            else:
                for v in arg.data:
                    vals.append(1.0 if v else 0.0)
        if len(vals) < n:
            raise Unknown('ctor len')
        return fcheck(make_vec('float', n, vals[:n]))
    if ty in ('int', 'ivec2', 'ivec3', 'ivec4', 'bool', 'bvec2', 'bvec3', 'bvec4'):
        kind = base_kind(ty)
        n = ty_len(ty)
        if not args:
            raise Unknown('ctor empty')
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
    raise Unknown('ctor type')


def f32_from_bits(bits):
    return struct.unpack('<f', struct.pack('<I', bits & 0xFFFFFFFF))[0]


def f32_sqrt_plain(x):
    x = f32(x)
    if math.isnan(x):
        return x
    if x < 0.0:
        return math.nan
    if x == 0.0:
        return x
    return f32(math.sqrt(x))


def sw_sin5(x):
    x = f32(x)
    x2 = f32(x * x)
    a = f32(SW_SIN5_A * x2 + SW_SIN5_B)
    b = f32(a * x2 + SW_SIN5_C)
    return f32(b * x)


SW_PI = f32(math.pi)
SW_HALF_PI = f32(1.5707964)
SW_QUARTER_PI = f32(math.pi / 4.0)
SW_PI2 = f32(0.15915494)
SW_DEG_TO_RAD = f32(SW_PI / f32(180.0))
SW_RAD_TO_DEG = f32(f32(180.0) / SW_PI)
SW_SIN5_A = f32(74.43889)
SW_SIN5_B = f32(-41.16937)
SW_SIN5_C = f32(6.2823086)
SW_LN2 = f32(math.log(2.0))
SW_LOG2_E = f32(math.log2(math.e))


def sw_round_ties_even(x):
    x = f32(x)
    if not math.isfinite(x) or abs(x) >= 8388608.0:
        return x
    r = round(x)
    if r == 0 and math.copysign(1.0, x) < 0:
        return -0.0
    return f32(float(r))


def sw_i32_cast(x):
    x = f32(x)
    if math.isnan(x):
        return 0
    if x >= 2147483648.0:
        return 2147483647
    if x <= -2147483648.0:
        return -2147483648
    return int(math.trunc(x))


def sw_sin(x):
    x = f32(x)
    x2 = f32(x * -SW_PI2 + 0.25)
    z = f32(0.25 - abs(f32(x2 - sw_round_ties_even(x2))))
    return sw_sin5(z)


def sw_cos(x):
    x = f32(x)
    x2 = f32(x * SW_PI2)
    z = f32(0.25 - abs(f32(x2 - sw_round_ties_even(x2))))
    return sw_sin5(z)


def sw_tan(x):
    return f32(float_binary('/', sw_sin(x), sw_cos(x)))


def sw_asin_4(x):
    x = f32(x)
    ax = abs(x)
    p = f32(1.5707288 + ax * f32(-0.2121144 + ax * f32(0.0742610 + ax * -0.0187293)))
    r = f32(1.5707964 - f32(f32_sqrt_plain(f32(1.0 - ax)) * p))
    return f32_from_bits(f32_bits(r) | (f32_bits(x) & 0x80000000))


def sw_asin_8(x):
    x = f32(x)
    ax = abs(x)
    p = f32(-0.0012624911)
    for c in (0.006700901, -0.017088126, 0.03089188, -0.050174305, 0.08897899, -0.2145988):
        p = f32(p * ax + f32(c))
    p = f32(SW_HALF_PI + ax * p)
    r = f32(1.5707964 - f32(f32_sqrt_plain(f32(1.0 - ax)) * p))
    return f32_from_bits(f32_bits(r) | (f32_bits(x) & 0x80000000))


def sw_asin_highp(x):
    x = f32(x)
    if math.isnan(x):
        return x
    if abs(x) > 1.0:
        return math.nan
    return f32(math.asin(x))


def sw_acos(x):
    return f32(1.5707964 - sw_asin_4(x))


def sw_atan_01(x):
    x = f32(x)
    x2 = f32(x * x)
    p = f32(0.0028662257)
    for c in (-0.016165737, 0.042909614, -0.07528964, 0.10656264, -0.142089, 0.19993551, -0.33333147):
        p = f32(p * x2 + f32(c))
    return f32(x + x * f32(x2 * p))


def sw_atan(x):
    x = f32(x)
    ax = abs(x)
    o = ax >= 1.0
    y = f32(1.0 / ax) if o else ax
    theta = sw_atan_01(y)
    r = f32(1.5707964 - theta) if o else theta
    return f32_from_bits(f32_bits(r) | (f32_bits(x) & 0x80000000))


def sw_atan2(y, x):
    y = f32(y); x = f32(x)
    s = y < 0.0
    theta = f32(-SW_PI) if s else f32(0.0)
    x0 = f32_from_bits((f32_bits(y) & 0x80000000) ^ f32_bits(x))
    y0 = abs(y)
    q = x0 < 0.0
    if q:
        theta = f32(theta + SW_HALF_PI)
    if q:
        x1, y1 = y0, f32(-x0)
    else:
        x1, y1 = x0, y0
    o = y1 >= x1
    if o:
        x2, y2 = y1, x1
    else:
        x2, y2 = x1, y1
    zero_x = x2 == 0.0
    inf_y = (f32_bits(y2) & 0x7FFFFFFF) == 0x7F800000
    atan2_theta = sw_atan_01(f32(float_binary('/', y2, x2)))
    if not zero_x and not inf_y:
        add = f32(SW_HALF_PI - atan2_theta) if o else atan2_theta
    elif inf_y:
        add = SW_QUARTER_PI
    else:
        add = f32(0.0)
    theta = f32(theta + add)
    precision_loss = s and q and o and not inf_y
    return f32(-atan2_theta) if precision_loss else theta


def sw_exp2(x):
    x = f32(x)
    limited = x if x < f32(128.0) else f32(128.0)
    floor_bound = f32_from_bits(0xC2FDFFFF)
    x0 = limited if limited > floor_bound else floor_bound
    i = sw_i32_cast(sw_round_ties_even(f32(x0 - f32(0.5))))
    ii = f32_from_bits((((i & 0xFFFFFFFF) + 127) & 0xFFFFFFFF) << 23 & 0xFFFFFFFF)
    f = f32(x0 - f32(float(i)))
    ff = f32_from_bits(0x3AF61905)
    for constant in (0x3C134806, 0x3D64AA23, 0x3E75EAD4, 0x3F31727B):
        ff = f32(f32(ff * f) + f32_from_bits(constant))
    ff = f32(f32(ff * f) + f32(1.0))
    return f32(ii * ff)

def sw_log2(x):
    x = f32(x)
    bits = f32_bits(x)
    x1bits = ((bits & 0x7F800000) >> 8) | 0x3F800000
    x1 = f32(f32(f32_from_bits(x1bits) - f32(1.4960938)) * f32(256.0))
    x0 = f32_from_bits((bits & 0x007FFFFF) | 0x3F800000)
    x2 = f32(f32(f32(f32(9.5428179e-2) * x0 + f32(4.7779095e-1)) * x0) + f32(1.9782813e-1))
    x3 = f32(f32(f32(f32(f32(1.6618466e-2) * x0 + f32(2.0350508e-1)) * x0 + f32(0.273829)) * x0) + f32(0.04049669))
    x1 = f32(x1 + f32(f32(x0 - f32(1.0)) * f32(float_binary('/', x2, x3))))
    return x if bits == 0x7F800000 else x1


def sw_exp(x):
    return sw_exp2(f32(SW_LOG2_E * f32(x)))


def sw_log(x):
    return f32(SW_LN2 * sw_log2(x))


def sw_pow(x, y):
    x = f32(x); y = f32(y)
    l = sw_log2(x)
    return sw_exp2(f32(l * y))


def sw_inversesqrt(x):
    return float_binary('/', 1.0, f32_sqrt_plain(x))


def sw_abs(x):
    return f32_from_bits(f32_bits(x) & 0x7FFFFFFF)


def sw_sign(x):
    x = f32(x)
    if x < 0.0:
        return f32(-1.0)
    if x > 0.0:
        return f32(1.0)
    return f32(0.0)


def sw_floor(x):
    x = f32(x)
    if not math.isfinite(x) or x == 0.0:
        return x
    r = math.floor(x)
    if r == 0 and x < 0:
        return -0.0
    return f32(float(r))


def sw_ceil(x):
    x = f32(x)
    if not math.isfinite(x) or x == 0.0:
        return x
    r = math.ceil(x)
    if r == 0 and x < 0:
        return -0.0
    return f32(float(r))


def sw_fract(x):
    x = f32(x)
    return min_sw(f32(x - sw_floor(x)), f32_from_bits(0x3F7FFFFF))

def fold_f32_sin(x):
    x = f32(x)
    if not math.isfinite(x):
        return math.nan
    return f32(math.sin(x))


def fold_f32_cos(x):
    x = f32(x)
    if not math.isfinite(x):
        return math.nan
    return f32(math.cos(x))


def fold_f32_tan(x):
    x = f32(x)
    if not math.isfinite(x):
        return math.nan
    return f32(math.tan(x))


def fold_f32_exp(x):
    x = f32(x)
    if math.isnan(x):
        return math.nan
    if x == math.inf:
        return math.inf
    if x == -math.inf:
        return f32(0.0)
    try:
        return f32(math.exp(x))
    except OverflowError:
        return math.inf


def fold_f32_exp2(x):
    x = f32(x)
    if math.isnan(x):
        return math.nan
    if x == math.inf:
        return math.inf
    if x == -math.inf:
        return f32(0.0)
    try:
        return f32(math.exp2(x))
    except OverflowError:
        return math.inf


def fold_f32_log(x):
    x = f32(x)
    if math.isnan(x):
        return math.nan
    if x < 0.0:
        return math.nan
    if x == 0.0:
        return -math.inf
    if x == math.inf:
        return math.inf
    return f32(math.log(x))


def fold_f32_log2(x):
    x = f32(x)
    if math.isnan(x):
        return math.nan
    if x < 0.0:
        return math.nan
    if x == 0.0:
        return -math.inf
    if x == math.inf:
        return math.inf
    return f32(f32(math.log(x)) / SW_LN2)


def fold_f32_pow(x, y):
    x = f32(x); y = f32(y)
    try:
        return f32(math.pow(x, y))
    except OverflowError:
        if x < 0.0 and math.isfinite(y) and y == math.trunc(y) and int(y) % 2:
            return -math.inf
        return math.inf
    except ValueError:
        if x == 0.0 and y < 0.0:
            if math.copysign(1.0, x) < 0.0 and math.isfinite(y) and y == math.trunc(y) and int(y) % 2:
                return -math.inf
            return math.inf
        return math.nan


def fold_f32_atan2(y, x):
    y = f32(y); x = f32(x)
    if math.isnan(y) or math.isnan(x):
        return math.nan
    return f32(math.atan2(y, x))


def fold_f32_min(a, b):
    a = f32(a); b = f32(b)
    if math.isnan(a):
        return b
    if math.isnan(b):
        return a
    if a == 0.0 and b == 0.0:
        return -0.0 if (math.copysign(1.0, a) < 0 or math.copysign(1.0, b) < 0) else a
    return a if a < b else b


def fold_f32_max(a, b):
    a = f32(a); b = f32(b)
    if math.isnan(a):
        return b
    if math.isnan(b):
        return a
    if a == 0.0 and b == 0.0:
        return 0.0 if (math.copysign(1.0, a) > 0 or math.copysign(1.0, b) > 0) else a
    return a if a > b else b


def min_sw(x, y):
    return x if x < y else y


def max_sw(x, y):
    return x if x > y else y


def f32_abs(x):
    return sw_abs(x)


def f32_sqrt_fold(x):
    return f32_sqrt_plain(x)


def runtime_unary(name, x):
    x = f32(x)
    if name == 'radians':
        return f32(x * SW_DEG_TO_RAD)
    if name == 'degrees':
        return f32(x * SW_RAD_TO_DEG)
    if name == 'sin':
        return sw_sin(x)
    if name == 'cos':
        return sw_cos(x)
    if name == 'tan':
        return sw_tan(x)
    if name == 'asin':
        return sw_asin_highp(x)
    if name == 'acos':
        return sw_acos(x)
    if name == 'atan':
        return sw_atan(x)
    if name == 'exp':
        return sw_exp(x)
    if name == 'log':
        return sw_log(x)
    if name == 'exp2':
        return sw_exp2(x)
    if name == 'log2':
        return sw_log2(x)
    if name == 'sqrt':
        return f32_sqrt_plain(x)
    if name == 'inversesqrt':
        return sw_inversesqrt(x)
    if name == 'abs':
        return sw_abs(x)
    if name == 'sign':
        return sw_sign(x)
    if name == 'floor':
        return sw_floor(x)
    if name == 'ceil':
        return sw_ceil(x)
    if name == 'fract':
        return sw_fract(x)
    raise Unknown('builtin ' + name)


def fold_unary(name, x):
    x = f32(x)
    if name == 'radians':
        return f32(x * SW_DEG_TO_RAD)
    if name == 'degrees':
        return f32(x * SW_RAD_TO_DEG)
    if name == 'sin':
        return fold_f32_sin(x)
    if name == 'cos':
        return fold_f32_cos(x)
    if name == 'tan':
        return fold_f32_tan(x)
    if name == 'asin':
        return math.nan if not math.isfinite(x) or abs(x) > 1.0 else (x if math.isnan(x) else f32(math.asin(x)))
    if name == 'acos':
        return math.nan if not math.isfinite(x) or abs(x) > 1.0 else f32(math.acos(x))
    if name == 'atan':
        if math.isnan(x):
            return math.nan
        if x == math.inf:
            return SW_HALF_PI
        if x == -math.inf:
            return f32(-SW_HALF_PI)
        return f32(math.atan(x))
    if name == 'exp':
        return fold_f32_exp(x)
    if name == 'log':
        return fold_f32_log(x)
    if name == 'exp2':
        return fold_f32_exp2(x)
    if name == 'log2':
        return fold_f32_log2(x)
    if name == 'sqrt':
        return f32_sqrt_plain(x)
    if name == 'inversesqrt':
        return float_binary('/', 1.0, f32_sqrt_plain(x))
    if name == 'abs':
        return sw_abs(x)
    if name == 'sign':
        return sw_sign(x)
    if name == 'floor':
        return sw_floor(x)
    if name == 'ceil':
        return sw_ceil(x)
    if name == 'fract':
        return f32(x - sw_floor(x))
    raise Unknown('builtin ' + name)


def f32_pow(x, y):
    return fold_f32_pow(x, y)


def builtin_call(name, args, runtime=True):
    if name in ('texture', 'texture2D', 'textureCube'):
        if any(is_unknown(a) for a in args):
            return UNKNOWN
        if len(args) not in (2, 3):
            raise Unknown('texture args')
        sampler = args[0]
        if sampler.ty not in ('sampler2D', 'samplerCube'):
            raise Unknown('texture sampler')
        if name == 'texture':
            if sampler.ty == 'sampler2D':
                coord_ty = 'vec2'
            else:
                coord_ty = 'vec3'
        elif name == 'texture2D':
            if sampler.ty != 'sampler2D':
                raise Unknown('texture sampler')
            coord_ty = 'vec2'
        else:
            if sampler.ty != 'samplerCube':
                raise Unknown('texture sampler')
            coord_ty = 'vec3'
        if args[1].ty != coord_ty:
            raise Unknown('texture coord')
        if len(args) == 3 and base_kind(args[2].ty) != 'float':
            raise Unknown('texture bias')
        return Val('vec4', [0.0, 0.0, 0.0, 1.0])
    if name in ('textureLod', 'textureProj', 'dFdx', 'dFdy', 'fwidth'):
        raise SeamUnsupported('unsupported builtin ' + name)
    if any(is_unknown(a) for a in args):
        return UNKNOWN
    if any(isinstance(a, (StructVal, ArrayVal)) for a in args):
        raise Unknown('aggregate builtin argument')

    def map_unary(fn):
        a = args[0]
        if base_kind(a.ty) != 'float':
            raise Unknown('builtin arg')
        out = [f32(fn(f32(v))) for v in a.data]
        return fcheck(make_vec('float', len(out), out))

    unary_names = ('radians', 'degrees', 'sin', 'cos', 'tan', 'asin', 'acos', 'atan',
                   'exp', 'log', 'exp2', 'log2', 'sqrt', 'inversesqrt', 'abs', 'sign',
                   'floor', 'ceil', 'fract')
    if name in unary_names and len(args) == 1:
        fn = runtime_unary if runtime else fold_unary
        return map_unary(lambda x: fn(name, x))
    if name == 'atan' and len(args) == 2:
        a, b = args
        if base_kind(a.ty) != 'float' or base_kind(b.ty) != 'float':
            raise Unknown('atan')
        if len(a.data) != len(b.data) and len(a.data) != 1 and len(b.data) != 1:
            raise Unknown('atan shape')
        n = max(len(a.data), len(b.data))
        out = []
        for i in range(n):
            y = a.data[0 if len(a.data) == 1 else i]
            x = b.data[0 if len(b.data) == 1 else i]
            out.append(sw_atan2(y, x) if runtime else fold_f32_atan2(y, x))
        return fcheck(make_vec('float', n, out))
    if name == 'pow' and len(args) == 2:
        a, b = args
        if base_kind(a.ty) != 'float' or base_kind(b.ty) != 'float':
            raise Unknown('pow')
        if len(a.data) != len(b.data) and len(a.data) != 1 and len(b.data) != 1:
            raise Unknown('pow shape')
        n = max(len(a.data), len(b.data))
        out = []
        for i in range(n):
            x = a.data[0 if len(a.data) == 1 else i]
            y = b.data[0 if len(b.data) == 1 else i]
            out.append(sw_pow(x, y) if runtime else fold_f32_pow(x, y))
        return fcheck(make_vec('float', n, out))
    if name in ('dot', 'distance', 'length', 'normalize', 'cross', 'reflect', 'refract',
                'faceforward', 'mix', 'clamp', 'min', 'max', 'step', 'smoothstep', 'mod',
                'matrixCompMult'):
        return builtin_vector(name, args, runtime)
    if name in ('any', 'all', 'not'):
        if len(args) != 1 or not args[0].ty.startswith('bvec'):
            raise Unknown(name)
        data = args[0].data
        if name == 'any':
            return make_scalar('bool', any(data))
        if name == 'all':
            return make_scalar('bool', all(data))
        return make_vec('bool', len(data), [not x for x in data])
    if name in ('lessThan', 'lessThanEqual', 'greaterThan', 'greaterThanEqual', 'equal', 'notEqual'):
        if len(args) != 2:
            raise Unknown(name)
        a, b = args
        if a.ty != b.ty or base_kind(a.ty) not in ('float', 'int', 'bool') or len(a.data) != len(b.data):
            raise Unknown(name)
        if name in ('lessThan', 'lessThanEqual', 'greaterThan', 'greaterThanEqual') and base_kind(a.ty) == 'bool':
            raise Unknown(name)
        fn = {
            'lessThan': lambda x, y: x < y,
            'lessThanEqual': lambda x, y: x <= y,
            'greaterThan': lambda x, y: x > y,
            'greaterThanEqual': lambda x, y: x >= y,
            'equal': lambda x, y: x == y,
            'notEqual': lambda x, y: x != y,
        }[name]
        if base_kind(a.ty) == 'bool':
            fn = (lambda x, y: (bool(x) == bool(y))) if name == 'equal' else (lambda x, y: (bool(x) != bool(y)))
        return make_vec('bool', len(a.data), [fn(x, y) for x, y in zip(a.data, b.data)])
    raise Unknown('builtin ' + name)


def f32_dot(a, b):
    return f32_dot_product(a, b)


def builtin_vector(name, args, runtime=True):
    if name == 'dot':
        if len(args) != 2 or args[0].ty != args[1].ty or base_kind(args[0].ty) != 'float':
            raise Unknown('dot')
        a, b = args
        return fcheck(make_scalar('float', f32_dot_product(a.data, b.data)))
    if name == 'distance':
        if len(args) != 2 or args[0].ty != args[1].ty or base_kind(args[0].ty) != 'float':
            raise Unknown('distance')
        a, b = args
        diff = [f32(f32(x) - f32(y)) for x, y in zip(a.data, b.data)]
        return fcheck(make_scalar('float', f32_sqrt_plain(f32_dot_product(diff, diff))))
    if name == 'length':
        if len(args) != 1 or base_kind(args[0].ty) != 'float':
            raise Unknown('length')
        a = args[0]
        return fcheck(make_scalar('float', f32_sqrt_plain(f32_dot_product(a.data, a.data))))
    if name == 'normalize':
        if len(args) != 1 or base_kind(args[0].ty) != 'float':
            raise Unknown('normalize')
        a = args[0]
        length = f32_sqrt_plain(f32_dot_product(a.data, a.data))
        inv = f32_recip(length)
        return fcheck(make_vec('float', len(a.data), [f32(f32(x) * inv) for x in a.data]))
    if name == 'cross':
        if len(args) != 2 or args[0].ty != 'vec3' or args[1].ty != 'vec3':
            raise Unknown('cross')
        a, b = args
        ax, ay, az = a.data
        bx, by, bz = b.data
        return fcheck(make_vec('float', 3, [
            f32(f32(f32(ay * bz)) - f32(f32(az * by))),
            f32(f32(f32(az * bx)) - f32(f32(ax * bz))),
            f32(f32(f32(ax * by)) - f32(f32(ay * bx))),
        ]))
    if name == 'reflect':
        if len(args) != 2 or args[0].ty != args[1].ty or base_kind(args[0].ty) != 'float':
            raise Unknown('reflect')
        inc, nrm = args
        d = f32(2.0 * f32_dot_product(nrm.data, inc.data))
        return fcheck(make_vec('float', len(inc.data), [
            f32(f32(x) - f32(f32(d) * f32(y))) for x, y in zip(inc.data, nrm.data)
        ]))
    if name == 'faceforward':
        if len(args) != 3 or not (args[0].ty == args[1].ty == args[2].ty) or base_kind(args[0].ty) != 'float':
            raise Unknown('faceforward')
        nv, iv, nref = args
        d = f32_dot_product(nref.data, iv.data)
        if d < 0.0:
            out = [f32(x) for x in nv.data]
        else:
            out = [f32(-f32(x)) for x in nv.data]
        return fcheck(make_vec('float', len(out), out))
    if name == 'refract':
        if len(args) != 3 or args[0].ty != args[1].ty or base_kind(args[0].ty) != 'float' or args[2].ty != 'float':
            raise Unknown('refract')
        inc, nrm, eta_val = args
        eta = f32(eta_val.data[0])
        d = f32_dot_product(nrm.data, inc.data)
        k = f32(f32(1.0) - f32(f32(f32(eta * eta)) * f32(f32(1.0) - f32(d * d))))
        if k < 0.0:
            return fcheck(make_vec('float', len(inc.data), [0.0] * len(inc.data)))
        scale = f32(f32(eta * d) + f32_sqrt_plain(k))
        return fcheck(make_vec('float', len(inc.data), [
            f32(f32(f32(eta * f32(x))) - f32(f32(scale) * f32(y)))
            for x, y in zip(inc.data, nrm.data)
        ]))
    if name == 'mix':
        if len(args) != 3 or args[0].ty != args[1].ty or base_kind(args[0].ty) != 'float':
            raise Unknown('mix')
        a, b, t = args
        if t.ty != a.ty and t.ty != 'float':
            raise Unknown('mix')
        n = len(a.data)
        out = []
        for i in range(n):
            start = a.data[i]
            ti = t.data[0 if len(t.data) == 1 else i]
            out.append(f32(f32(f32(ti) * f32(f32(b.data[i]) - f32(start))) + f32(start)))
        return fcheck(make_vec('float', n, out))
    if name == 'clamp':
        if len(args) != 3 or base_kind(args[0].ty) != 'float':
            raise Unknown('clamp')
        x, lo, hi = args
        if base_kind(x.ty) != 'float':
            raise Unknown('clamp')
        if lo.ty != hi.ty or (lo.ty != x.ty and lo.ty != 'float'):
            raise Unknown('clamp')
        n = len(x.data)
        out = []
        for i in range(n):
            v = x.data[i]
            l = lo.data[0 if len(lo.data) == 1 else i]
            h = hi.data[0 if len(hi.data) == 1 else i]
            out.append(min_sw(max_sw(f32(v), f32(l)), f32(h)))
        return fcheck(make_vec('float', n, out))
    if name in ('min', 'max', 'mod'):
        if len(args) != 2 or base_kind(args[0].ty) != 'float':
            raise Unknown(name)
        a, b = args
        if b.ty != a.ty and b.ty != 'float':
            raise Unknown(name)
        n = len(a.data)
        out = []
        for i in range(n):
            x = f32(a.data[i])
            y = f32(b.data[0 if len(b.data) == 1 else i])
            if name == 'min':
                r = min_sw(x, y) if runtime else fold_f32_min(x, y)
            elif name == 'max':
                r = max_sw(x, y) if runtime else fold_f32_max(x, y)
            else:
                if y == 0.0:
                    r = math.nan
                else:
                    r = f32(f32(x) - f32(f32(y) * sw_floor(f32(float_binary('/', x, y)))))
            out.append(f32(r))
        return fcheck(make_vec('float', n, out))
    if name == 'step':
        if len(args) != 2 or base_kind(args[0].ty) != 'float':
            raise Unknown('step')
        edge, x = args
        if base_kind(x.ty) != 'float' or (edge.ty != x.ty and edge.ty != 'float'):
            raise Unknown('step')
        n = len(x.data)
        out = []
        for i in range(n):
            e = f32(edge.data[0 if len(edge.data) == 1 else i])
            v = f32(x.data[i])
            ok = (v >= e) if runtime else not (v < e)
            out.append(1.0 if ok else 0.0)
        return fcheck(make_vec('float', n, out))
    if name == 'smoothstep':
        if len(args) != 3 or base_kind(args[0].ty) != 'float':
            raise Unknown('smoothstep')
        e0, e1, x = args
        if e0.ty != e1.ty or base_kind(x.ty) != 'float' or (x.ty != e0.ty and e0.ty != 'float'):
            raise Unknown('smoothstep')
        n = len(x.data)
        out = []
        for i in range(n):
            a = f32(e0.data[0 if len(e0.data) == 1 else i])
            b = f32(e1.data[0 if len(e1.data) == 1 else i])
            v = f32(x.data[i])
            t = min_sw(max_sw(f32(float_binary('/', f32(v - a), f32(b - a))), f32(0.0)), f32(1.0))
            out.append(f32(f32(f32(t * t)) * f32(f32(3.0) - f32(f32(2.0) * t))))
        return fcheck(make_vec('float', n, out))
    if name == 'matrixCompMult':
        if len(args) != 2 or not args[0].ty.startswith('mat') or args[0].ty != args[1].ty:
            raise Unknown('matrixCompMult')
        a, b = args
        return fcheck(Val(a.ty, [f32(f32(x) * f32(y)) for x, y in zip(a.data, b.data)]))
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


def default_val(ty, structs=None):
    ty = TYPE_ALIASES.get(ty, ty)
    if ty.startswith('struct:'):
        name = ty.split(':', 1)[1]
        if structs is None or name not in structs:
            raise SeamUnsupported('unknown struct ' + name)
        fields = {}
        for fname, fty, alen in structs[name]:
            if alen is not None:
                fields[fname] = ArrayVal(fty, [default_val(fty, structs) for _ in range(alen)])
            else:
                fields[fname] = default_val(fty, structs)
        return StructVal(name, fields)
    if ty.startswith('mat'):
        n = int(ty[3:])
        return Val(ty, [0.0] * (n * n))
    kind = base_kind(ty)
    n = ty_len(ty)
    if kind == 'int':
        return make_vec('int', n, [0] * n)
    if kind == 'bool':
        return make_vec('bool', n, [0] * n)
    if kind == 'float':
        return make_vec('float', n, [0.0] * n)
    if ty.startswith('sampler'):
        return Val(ty, [0])
    return UNKNOWN


def is_float_gen_ty(ty):
    return ty == 'float' or re.fullmatch(r'vec[234]', ty) is not None


def is_builtin_signature_py(name, params, essl3=True):
    if essl3 and name == 'texture':
        name = 'textureCube' if params and params[0] == 'samplerCube' else 'texture2D'
    if len(params) == 1:
        a = params[0]
        if name in ('radians', 'degrees', 'sin', 'cos', 'tan', 'asin', 'acos', 'atan',
                    'exp', 'log', 'exp2', 'log2', 'sqrt', 'inversesqrt', 'abs', 'sign',
                    'floor', 'ceil', 'fract', 'length', 'normalize', 'dFdx', 'dFdy', 'fwidth'):
            return is_float_gen_ty(a)
        if name in ('any', 'all', 'not'):
            return re.fullmatch(r'bvec[234]', a) is not None
    if len(params) == 2:
        a, b = params
        if name in ('pow', 'atan', 'distance', 'dot', 'reflect'):
            return is_float_gen_ty(a) and a == b
        if name in ('mod', 'min', 'max'):
            return is_float_gen_ty(a) and (b == a or b == 'float')
        if name == 'step':
            return is_float_gen_ty(b) and (a == b or a == 'float')
        if name == 'cross':
            return a == 'vec3' and b == 'vec3'
        if name == 'matrixCompMult':
            return a.startswith('mat') and a == b
        if name in ('lessThan', 'lessThanEqual', 'greaterThan', 'greaterThanEqual'):
            return a == b and re.fullmatch(r'i?vec[234]', a) is not None
        if name in ('equal', 'notEqual'):
            return a == b and re.fullmatch(r'[ib]?vec[234]', a) is not None
        if name == 'texture2D':
            return a == 'sampler2D' and b == 'vec2'
        if name in ('texture2DProj',):
            return a == 'sampler2D' and re.fullmatch(r'vec[34]', b) is not None
        if name == 'textureCube':
            return a == 'samplerCube' and b == 'vec3'
    if len(params) == 3:
        a, b, c = params
        if name == 'clamp':
            return is_float_gen_ty(a) and b == c and (b == a or b == 'float')
        if name == 'mix':
            return is_float_gen_ty(a) and a == b and (c == a or c == 'float')
        if name == 'smoothstep':
            return is_float_gen_ty(c) and a == b and (a == c or a == 'float')
        if name == 'faceforward':
            return is_float_gen_ty(a) and a == b and b == c
        if name == 'refract':
            return is_float_gen_ty(a) and a == b and c == 'float'
        if name == 'texture2D':
            return a == 'sampler2D' and b == 'vec2' and c == 'float'
        if name == 'texture2DProj':
            return a == 'sampler2D' and re.fullmatch(r'vec[34]', b) is not None and c == 'float'
        if name in ('texture2DLod', 'texture2DProjLod'):
            if name == 'texture2DLod':
                return a == 'sampler2D' and b == 'vec2' and c == 'float'
            return a == 'sampler2D' and re.fullmatch(r'vec[34]', b) is not None and c == 'float'
        if name == 'textureCube':
            return a == 'samplerCube' and b == 'vec3' and c == 'float'
        if name == 'textureCubeLod':
            return a == 'samplerCube' and b == 'vec3' and c == 'float'
    return False


class Parser:
    def __init__(self, tokens, vertex=True):
        self.tokens = tokens
        self.pos = 0
        self.structs = {}
        self.struct_order = []
        self.anon_struct = 0
        self.prec_scopes = [{
            'float': 'high' if vertex else None,
            'int': 'high' if vertex else 'medium',
            'sampler': 'low',
        }]

    def push_prec(self):
        self.prec_scopes.append(dict(self.prec_scopes[-1]))

    def pop_prec(self):
        self.prec_scopes.pop()

    def check_precision(self, ty, quals):
        precs = [q for q in ('lowp', 'mediump', 'highp') if q in quals['qual']]
        if len(precs) > 1:
            raise Unknown('precision qualifier')
        explicit = precs[0] if precs else None
        ty_norm = TYPE_ALIASES.get(ty, ty)
        if ty_norm.startswith('struct:') or ty_norm in self.structs:
            if explicit is not None:
                raise Unknown('struct precision')
            return
        if ty_norm == 'void':
            if explicit is not None:
                raise Unknown('void precision')
            return
        if ty_norm == 'bool' or ty_norm.startswith('bvec'):
            if explicit is not None:
                raise Unknown('bool precision')
            return
        if ty_norm == 'int' or ty_norm.startswith('ivec'):
            return
        if ty_norm.startswith('sampler'):
            return
        if ty_norm == 'float' or ty_norm.startswith('vec') or ty_norm.startswith('mat'):
            if explicit is None and self.prec_scopes[-1]['float'] is None:
                raise Unknown('No precision specified for (float)')
            return

    def update_precision(self, prec, ty_name):
        if prec not in ('lowp', 'mediump', 'highp'):
            raise Unknown('precision')
        if ty_name == 'float':
            self.prec_scopes[-1]['float'] = prec
        elif ty_name == 'int':
            self.prec_scopes[-1]['int'] = prec
        elif ty_name in ('sampler2D', 'samplerCube'):
            self.prec_scopes[-1]['sampler'] = prec
        else:
            raise Unknown('precision type')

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

    def check_identifier(self, name):
        if not self.is_ident(name):
            raise Unknown('identifier')
        if (name in ESSL3_KEYWORDS or name in ESSL3_RESERVED
                or TYPE_ALIASES.get(name, name) in BUILTIN_TYPES
                or name.startswith(('gl_', 'webgl_', '_webgl_')) or '__' in name):
            raise Unknown('identifier reserved')

    def starts_decl(self):
        token = self.peek()
        if token in QUALIFIERS or token in ('layout', 'struct'):
            return True
        if token in BUILTIN_TYPES or TYPE_ALIASES.get(token) in BUILTIN_TYPES:
            return True
        if token in self.structs:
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

    def parse_struct_definition(self):
        self.expect('struct')
        name = None
        if self.peek() != '{':
            name = self.take()
            if not self.is_ident(name):
                raise Unknown('struct')
        if self.peek() != '{':
            if name is not None and name in self.structs:
                return name, self.structs[name]
            raise Unknown('struct type')
        if name is not None:
            self.check_identifier(name)
        self.expect('{')
        fields = []
        seen_fields = set()
        while not self.accept('}'):
            if self.peek() is None:
                raise Unknown('struct fields')
            quals = self.parse_qualifiers()
            fty, _ = self.parse_type(quals)
            self.check_precision(fty, quals)
            while True:
                fname = self.take()
                self.check_identifier(fname)
                if fname in seen_fields:
                    raise Unknown('duplicate field')
                seen_fields.add(fname)
                arr = None
                if self.accept('['):
                    if self.peek() != ']':
                        arr = self.parse_assign()
                    self.expect(']')
                fields.append((fty, fname, arr))
                if not self.accept(','):
                    break
            self.expect(';')
        if name is None:
            name = f'$anon{self.anon_struct}'
            self.anon_struct += 1
        self.structs[name] = fields
        self.struct_order.append((name, fields))
        return name, fields

    def parse_type(self, quals=None):
        if quals is None:
            quals = self.parse_qualifiers()
        if self.peek() == 'struct':
            name, _fields = self.parse_struct_definition()
            return 'struct:' + name, quals
        token = self.take()
        token = TYPE_ALIASES.get(token, token)
        if token not in BUILTIN_TYPES and token not in self.structs:
            raise Unknown('type ' + token)
        if token in self.structs:
            return 'struct:' + token, quals
        return token, quals

    def parse_declarators(self, allow_init=True):
        declarators = []
        while True:
            name = self.take()
            self.check_identifier(name)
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
                prec = self.take()
                ty_name = self.take()
                self.expect(';')
                self.update_precision(prec, ty_name)
                continue
            if self.peek() == '#':
                while self.take() != ';' and self.peek() is not None:
                    pass
                continue
            if self.peek() == 'struct' and self.peek(1) != '(':
                name, _fields = self.parse_struct_definition()
                if self.accept(';'):
                    continue
                decls = self.parse_declarators()
                self.expect(';')
                items.append(('decl', 'struct:' + name, {'qual': set(), 'location': None}, decls))
                continue
            quals = self.parse_qualifiers()
            ty, quals = self.parse_type(quals)
            self.check_precision(ty, quals)
            name = self.take()
            self.check_identifier(name)
            if self.peek() == '(':
                params = self.parse_params()
                param_types = [TYPE_ALIASES.get(p[1], p[1]) for p in params]
                if not any(p[3] is not None for p in params):
                    if not (name == 'texture'):
                        if is_builtin_signature_py(name, param_types):
                            raise Unknown('builtin redefine')
                if TYPE_ALIASES.get(ty, ty).startswith('sampler'):
                    raise Unknown('sampler return')
                for pquals, pty, _pname, _parr in params:
                    if pty.startswith('sampler') and ('out' in pquals['qual'] or 'inout' in pquals['qual']):
                        raise Unknown('sampler out param')
                if self.peek() == '{':
                    body = self.parse_block()
                    items.append(('func', ty, name, params, body))
                else:
                    self.expect(';')
                    items.append(('proto', ty, name, params))
                continue
            if TYPE_ALIASES.get(ty, ty).startswith('sampler') and 'uniform' not in quals['qual']:
                raise Unknown('sampler non-uniform')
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
            self.check_precision(ty, quals)
            name = None
            array = None
            if self.is_ident(self.peek()) and self.peek() not in BUILTIN_TYPES and self.peek() not in TYPE_ALIASES:
                name = self.take()
                self.check_identifier(name)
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
        self.push_prec()
        stmts = []
        try:
            while not self.accept('}'):
                stmts.append(self.parse_stmt())
        finally:
            self.pop_prec()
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
                if quals['qual'] & {'uniform', 'in', 'out', 'inout', 'attribute', 'varying'}:
                    raise Unknown('storage qualifier local')
                ty, quals = self.parse_type(quals)
                self.check_precision(ty, quals)
                if TYPE_ALIASES.get(ty, ty).startswith('sampler'):
                    raise Unknown('sampler local')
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
            prec = self.take()
            ty_name = self.take()
            self.expect(';')
            self.update_precision(prec, ty_name)
            return ('empty',)
        if token in ('switch', 'case', 'default'):
            raise Unknown('switch')
        if token == 'struct' and self.peek(1) != '(':
            name, _fields = self.parse_struct_definition()
            if self.accept(';'):
                return ('empty',)
            decls = self.parse_declarators()
            self.expect(';')
            return ('decl', 'struct:' + name, {'qual': set(), 'location': None}, decls)
        if self.starts_decl():
            quals = self.parse_qualifiers()
            if quals['qual'] & {'uniform', 'in', 'out', 'inout', 'attribute', 'varying'}:
                raise Unknown('storage qualifier local')
            ty, quals = self.parse_type(quals)
            self.check_precision(ty, quals)
            if TYPE_ALIASES.get(ty, ty).startswith('sampler'):
                raise Unknown('sampler local')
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


def parse_source(source, vertex=True):
    body = strip_version(source)
    body = re.sub(r'\b__LINE__\b', lambda m: str(2 + body[:m.start()].count('\n')), body)
    tokens = tokenize(body)
    p = Parser(tokens, vertex)
    items = p.parse_program()
    structs = [('struct', name, fields) for name, fields in p.struct_order]
    return structs + items


EvalSignal = object()


class ConstEnv:
    def __init__(self, structs=None):
        self.scopes = [{}]
        self.structs = structs if structs is not None else {}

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


def collect_structs(items):
    defs = {}
    env = ConstEnv(defs)
    for item in items:
        if item[0] != 'struct':
            continue
        name, raw_fields = item[1], item[2]
        fields = []
        for fty, fname, array_expr in raw_fields:
            if isinstance(fty, str) and fty in TYPE_ALIASES:
                fty = TYPE_ALIASES[fty]
            if array_expr is None:
                alen = None
            else:
                val = const_eval(array_expr, env)
                if val is None or is_unknown(val) or base_kind(val.ty) != 'int' or len(val.data) != 1:
                    raise Unknown('struct array size')
                alen = int(val.data[0])
                if alen < 0 or alen > 256:
                    raise InvalidProgram('struct array size')
            fields.append((fname, fty, alen))
        defs[name] = fields
    return defs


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
        const_eval(expr[1], env)
        const_eval(expr[2], env)
        return None
    if kind == 'call':
        name = expr[1]
        args = [const_eval(arg, env) for arg in expr[2]]
        if any(arg is None for arg in args):
            return None
        try:
            candidate = TYPE_ALIASES.get(name, name)
            if candidate in env.structs:
                return construct_val(candidate, args, env.structs)
            if candidate in BUILTIN_TYPES and not candidate.startswith('sampler') and candidate != 'void':
                return construct_val(candidate, args, env.structs)
            return builtin_call(candidate, args, runtime=False)
        except Unknown:
            return None
    if kind == 'field':
        base = const_eval(expr[1], env)
        if base is None:
            return None
        try:
            return apply_field(base, expr[2], env.structs)
        except Unknown:
            return None
    if kind == 'index':
        base = const_eval(expr[1], env)
        idx = const_eval(expr[2], env)
        if base is None or idx is None:
            return None
        try:
            return apply_index(base, idx, env.structs)
        except Unknown:
            return None
    if kind == 'cast':
        return None
    raise SeamUnsupported('constant expression ' + kind)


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
        elif item[0] == 'struct':
            continue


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
    elif kind == 'while':
        const_eval(stmt[1], env)
        scan_const_stmt(stmt[2], env)
    elif kind == 'do':
        scan_const_stmt(stmt[1], env)
        const_eval(stmt[2], env)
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
    structs = collect_structs(items)
    env = ConstEnv(structs)
    scan_const_init_scope(items, env)
    env.scopes = [env.scopes[0]]


UNIFORM_COUNTS = {'f1': 1, 'f2': 2, 'f3': 3, 'f4': 4, 'i1': 1, 'i2': 2, 'i3': 3, 'i4': 4, 'm2': 4}


def uniform_spec_valid(spec):
    for entry in spec.split(';'):
        if not entry:
            continue
        equal = entry.split('=')
        if len(equal) != 2:
            return False
        lhs, rhs = equal
        colon = lhs.split(':')
        if len(colon) != 2:
            return False
        kind, name = colon
        if not name or kind not in UNIFORM_COUNTS:
            return False
        if len(rhs.split(',')) != UNIFORM_COUNTS[kind]:
            return False
    return True


def parse_uniform_spec(spec):
    entries = []
    for entry in spec.split(';'):
        if not entry:
            continue
        equal = entry.split('=')
        if len(equal) != 2:
            raise InvalidProgram('uniform spec')
        lhs, rhs = equal
        colon = lhs.split(':')
        if len(colon) != 2:
            raise InvalidProgram('uniform spec')
        kind, name = colon
        if not name or kind not in UNIFORM_COUNTS:
            raise InvalidProgram('uniform spec')
        parts = rhs.split(',')
        if len(parts) != UNIFORM_COUNTS[kind]:
            raise InvalidProgram('uniform spec')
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
        self.literal_cache = {}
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
                walk_expr(expr[1]); walk_expr(expr[2])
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


def default_attr_val(ty):
    ty = TYPE_ALIASES.get(ty, ty)
    if ty.startswith('mat') or base_kind(ty) != 'float':
        return default_val(ty)
    n = ty_len(ty)
    values = [0.0] * n
    if n == 4:
        values[3] = 1.0
    return make_vec('float', n, values)


class Interpreter:
    def __init__(self, items, vertex, uniforms, attrs=None, varyings=None, instance=0,
                 frag_coord=None, point_coord=None, front_facing=None, structs=None, program=None):
        self.items = items
        self.prog = program if program is not None else StageProgram(items, vertex)
        self.vertex = vertex
        self.uniforms = uniforms
        self.attrs = attrs or {}
        self.varyings = varyings or {}
        self.instance = instance
        self.frag_coord = frag_coord
        self.point_coord = point_coord
        self.front_facing = front_facing
        self.structs = structs if structs is not None else collect_structs(items)
        self.env = RuntimeEnv()
        self.outputs = {}
        self.declared_ins = []
        self.declared_outs = []
        self.declared_frag_outs = []
        self.declared_uniforms = {}
        self.call_stack = []
        self.discarded = False

    def eval_array_len(self, array_expr):
        if array_expr is None:
            return None
        value = self.eval_expr(array_expr)
        if is_unknown(value) or base_kind(value.ty) != 'int':
            raise InvalidProgram('array size')
        length = int(value.data[0])
        if length < 0 or length > 256:
            raise InvalidProgram('array size')
        return length

    def uniform_component(self, raw, ty_norm, index):
        if isinstance(raw, ArrayVal) and index < len(raw.items):
            return raw.items[index]
        if ty_norm.startswith('sampler'):
            unit = 0
            if isinstance(raw, Val) and raw.data:
                unit = s32(int(raw.data[0]))
            return Val(ty_norm, [unit])
        if isinstance(raw, Val):
            n = ty_len(ty_norm)
            chunk = raw.data[index * n:(index + 1) * n]
            vals = [raw_value for raw_value in chunk]
            if base_kind(ty_norm) == 'bool':
                vals = [1 if v != 0 else 0 for v in vals]
            vals.extend(default_val(ty_norm, self.structs).data[len(vals):])
            if base_kind(ty_norm) == 'int':
                return make_vec('int', n, [s32(int(v)) for v in vals])
            if ty_norm.startswith('mat') or base_kind(ty_norm) == 'float':
                return Val(ty_norm, [f32(float(v)) for v in vals]) if ty_norm.startswith('mat') else make_vec('float', n, [f32(float(v)) for v in vals])
        return default_val(ty_norm, self.structs)

    def uniform_value(self, name, ty_norm):
        raw = self.uniforms.get(name)
        if raw is None:
            return default_val(ty_norm, self.structs)
        if ty_norm.startswith('struct:') or ty_norm == 'array':
            return raw
        if ty_norm.startswith('sampler'):
            if isinstance(raw, Val) and raw.data:
                return Val(ty_norm, [s32(int(raw.data[0]))])
            return default_val(ty_norm, self.structs)
        if not isinstance(raw, Val):
            return default_val(ty_norm, self.structs)
        n = ty_len(ty_norm)
        if base_kind(ty_norm) == 'bool':
            vals = [(1 if v != 0 else 0) for v in raw.data[:n]]
            vals.extend([0] * (n - len(vals)))
            return make_vec('bool', n, vals)
        if ty_norm.startswith('mat'):
            vals = [f32(float(v)) for v in raw.data[:n]]
            vals.extend([0.0] * (n - len(vals)))
            return Val(ty_norm, vals)
        if base_kind(ty_norm) == 'int':
            vals = [s32(int(v)) for v in raw.data[:n]]
            vals.extend([0] * (n - len(vals)))
            return make_vec('int', n, vals)
        if base_kind(ty_norm) == 'float':
            vals = [f32(float(v)) for v in raw.data[:n]]
            vals.extend([0.0] * (n - len(vals)))
            return make_vec('float', n, vals)
        return raw

    def define_builtins(self):
        env = self.env
        env.define('gl_DepthRange', VarCell(GL_DEPTH_RANGE_VALUE))
        if self.vertex:
            env.define('gl_InstanceID', VarCell(Val('int', [s32(self.instance)])))
            env.define('gl_Position', VarCell(ZERO_VEC4))
            env.define('gl_PointSize', VarCell(ONE_FLOAT))
        else:
            env.define('gl_FragColor', VarCell(ZERO_VEC4))
            env.define('gl_FragData', VarCell(ArrayVal('vec4', [ZERO_VEC4])))
            env.define('gl_FragCoord', VarCell(self.frag_coord if self.frag_coord is not None else UNKNOWN))
            env.define('gl_FrontFacing', VarCell(
                Val('bool', [1 if self.front_facing else 0]) if self.front_facing is not None else UNKNOWN))
            env.define('gl_PointCoord', VarCell(self.point_coord if self.point_coord is not None else UNKNOWN))

    def initialize(self):
        env = self.env
        self.define_builtins()
        for item in self.prog.items:
            if item[0] != 'decl':
                continue
            _, ty, quals, decls = item
            qual = quals['qual']
            ty_norm = TYPE_ALIASES.get(ty, ty)
            for name, array_expr, init in decls:
                alen = self.eval_array_len(array_expr)
                def decl_default(ty=ty_norm, alen=alen):
                    if alen is not None:
                        return ArrayVal(ty, [default_val(ty, self.structs) for _ in range(alen)])
                    return default_val(ty, self.structs)
                if 'uniform' in qual:
                    self.declared_uniforms[name] = ty_norm
                    if alen is not None and not (isinstance(self.uniforms.get(name), ArrayVal)):
                        val = ArrayVal(ty_norm, [
                            self.uniform_component(self.uniforms.get(name), ty_norm, index)
                            for index in range(alen)
                        ])
                    else:
                        val = self.uniform_value(name, ty_norm)
                    env.define(name, VarCell(val))
                elif 'in' in qual and self.vertex:
                    location = quals.get('location')
                    if alen is not None:
                        val = ArrayVal(ty_norm, [default_attr_val(ty_norm) for _ in range(alen)])
                    else:
                        val = self.attrs.get(location)
                        if val is None:
                            val = default_attr_val(ty_norm)
                    env.define(name, VarCell(val))
                    self.declared_ins.append((name, ty_norm, alen))
                elif ('in' in qual or 'varying' in qual) and not self.vertex:
                    val = self.varyings.get(name)
                    if alen is not None:
                        if not isinstance(val, ArrayVal):
                            val = ArrayVal(ty_norm, [default_val(ty_norm, self.structs) for _ in range(alen)])
                    elif val is None:
                        val = default_val(ty_norm, self.structs)
                    env.define(name, VarCell(val))
                    self.declared_ins.append((name, ty_norm, alen))
                elif 'out' in qual or 'varying' in qual or 'attribute' in qual:
                    cell = VarCell(decl_default())
                    env.define(name, cell)
                    if self.vertex:
                        self.declared_outs.append((name, ty_norm, alen, cell))
                    else:
                        self.declared_frag_outs.append((name, ty_norm, alen, cell))
                else:
                    if array_expr is not None:
                        size_val = self.eval_expr(array_expr)
                        if is_unknown(size_val) or base_kind(size_val.ty) != 'int':
                            raise InvalidProgram('array size')
                        size = int(size_val.data[0])
                        if size < 0 or size > 256:
                            raise InvalidProgram('array size')
                        arr = ArrayVal(ty_norm, [default_val(ty_norm, self.structs) for _ in range(size)])
                        if init is not None:
                            val = self.eval_expr(init)
                            if not isinstance(val, ArrayVal) or len(val.items) != size:
                                raise InvalidProgram('array init')
                            arr = ArrayVal(ty_norm, list(val.items))
                        env.define(name, VarCell(arr))
                    else:
                        val = default_val(ty_norm, self.structs)
                        if init is not None:
                            val = self.coerce_assign(self.eval_expr(init), ty_norm)
                        env.define(name, VarCell(val))

    def coerce_assign(self, val, ty):
        if is_unknown(val):
            return val
        ty = TYPE_ALIASES.get(ty, ty)
        if val.ty == ty or isinstance(val, (StructVal, ArrayVal)):
            return val
        if isinstance(val, Val):
            if ty.startswith('mat') or base_kind(ty) in ('float', 'int', 'bool'):
                if base_kind(val.ty) in ('float', 'int', 'bool'):
                    if base_kind(ty) == base_kind(val.ty):
                        return val
                    return construct_val(ty, [val], self.structs)
        return val

    def lookup_expr(self, name):
        cell = self.env.lookup(name)
        if cell is not None:
            return cell.val if isinstance(cell, VarCell) else cell
        if name in BUILTIN_CONSTANTS:
            return Val('int', [s32(BUILTIN_CONSTANTS[name])])
        if name == '__VERSION__':
            return Val('int', [300])
        if name == 'gl_MaxVaryingVectors':
            return Val('int', [31])
        raise InvalidProgram('undeclared ' + name)

    def lvalue(self, expr):
        kind = expr[0]
        if kind == 'ident':
            name = expr[1]
            cell = self.env.lookup(name)
            if not isinstance(cell, VarCell):
                raise InvalidProgram('undeclared lvalue ' + name)
            return LRef(lambda: cell.val, lambda v: setattr(cell, 'val', self.check_assign(v)))
        if kind == 'index':
            base_ref = self.lvalue(expr[1])
            idx = self.eval_expr(expr[2])
            if is_unknown(idx):
                raise InvalidProgram('index unknown')
            i = int(idx.data[0])
            base = base_ref.get()
            if isinstance(base, ArrayVal):
                if i < 0 or i >= len(base.items):
                    i = max(0, min(len(base.items) - 1, i)) if base.items else 0
                    if not base.items:
                        raise InvalidProgram('array index')
                def getter():
                    return base_ref.get().items[i]
                def setter(v):
                    arr = base_ref.get()
                    new_items = list(arr.items)
                    new_items[i] = self.check_assign(v)
                    base_ref.set(ArrayVal(arr.elem_ty, new_items))
                return LRef(getter, setter)
            if is_unknown(base) or not isinstance(base, Val):
                raise InvalidProgram('index base')
            if base.ty.startswith('vec') or base.ty.startswith('ivec') or base.ty.startswith('bvec'):
                if i < 0 or i >= len(base.data):
                    raise InvalidProgram('vec index')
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
                if i < 0 or i >= n:
                    raise InvalidProgram('mat index')
                def getter():
                    cur = base_ref.get()
                    return make_vec('float', n, cur.data[i * n:(i + 1) * n])
                def setter(v):
                    cur = base_ref.get()
                    data = list(cur.data)
                    data[i * n:(i + 1) * n] = v.data[:n]
                    base_ref.set(Val(cur.ty, data))
                return LRef(getter, setter)
            raise InvalidProgram('index lvalue')
        if kind == 'field':
            base_ref = self.lvalue(expr[1])
            field = expr[2]
            base = base_ref.get()
            if isinstance(base, StructVal):
                if field not in base.fields:
                    raise InvalidProgram('struct field ' + field)
                def getter():
                    return base_ref.get().fields[field]
                def setter(v):
                    cur = base_ref.get()
                    new_fields = dict(cur.fields)
                    new_fields[field] = self.check_assign(v)
                    base_ref.set(StructVal(cur.ty.split(':', 1)[1], new_fields))
                return LRef(getter, setter)
            if is_unknown(base) or not isinstance(base, Val):
                raise InvalidProgram('field base')
            if len(base.data) == 1 and len(field) == 1:
                return base_ref
            indices = swizzle_indices(field)
            if any(i >= len(base.data) for i in indices):
                raise InvalidProgram('swizzle range')
            def getter():
                cur = base_ref.get()
                if is_unknown(cur):
                    return UNKNOWN
                kind_base = base_kind(cur.ty)
                if len(indices) == 1:
                    return make_scalar(kind_base, cur.data[indices[0]])
                return make_vec(kind_base, len(indices), [cur.data[i] for i in indices])
            def setter(v):
                cur = base_ref.get()
                if is_unknown(cur):
                    return
                data = list(cur.data)
                kind_base = base_kind(cur.ty)
                if len(indices) == 1:
                    data[indices[0]] = v.data[0]
                else:
                    for j, idx in enumerate(indices):
                        data[idx] = v.data[j]
                base_ref.set(make_vec(kind_base, len(data), data))
            return LRef(getter, setter)
        raise SeamUnsupported('lvalue ' + kind)

    def check_assign(self, val):
        if is_unknown(val):
            return val
        fcheck(val)
        return val

    def eval_expr(self, expr):
        kind = expr[0]
        if kind == 'int':
            cache = self.prog.literal_cache
            val = cache.get(expr)
            if val is None:
                val = Val('int', [s32(expr[1])])
                cache[expr] = val
            return val
        if kind == 'bool':
            cache = self.prog.literal_cache
            val = cache.get(expr)
            if val is None:
                val = Val('bool', [1 if expr[1] else 0])
                cache[expr] = val
            return val
        if kind == 'float':
            cache = self.prog.literal_cache
            val = cache.get(expr)
            if val is None:
                val = fcheck(Val('float', [f32(expr[1])]))
                cache[expr] = val
            return val
        if kind == 'ident':
            return self.lookup_expr(expr[1])
        if kind == 'unary':
            op = expr[1]
            if op in ('++', '--'):
                ref = self.lvalue(expr[2])
                old = ref.get()
                if is_unknown(old):
                    raise InvalidProgram('inc unknown')
                delta = make_scalar(base_kind(old.ty), 1 if op == '++' else -1)
                try:
                    new = apply_binary('+' if op == '++' else '-', old, delta)
                except Unknown as error:
                    raise InvalidProgram(str(error))
                ref.set(new)
                return new
            try:
                result = apply_unary(op, self.eval_expr(expr[2]))
            except Unknown as error:
                raise InvalidProgram(str(error))
            return fcheck(result)
        if kind == 'post':
            ref = self.lvalue(expr[2])
            old = ref.get()
            if is_unknown(old):
                raise InvalidProgram('post unknown')
            op = expr[1]
            delta = make_scalar(base_kind(old.ty), 1 if op == '++' else -1)
            try:
                new = apply_binary('+' if op == '++' else '-', old, delta)
            except Unknown as error:
                raise InvalidProgram(str(error))
            ref.set(new)
            return old
        if kind == 'binary':
            op = expr[1]
            if op in ('&&', '||'):
                left = self.eval_expr(expr[2])
                if is_unknown(left):
                    raise InvalidProgram('bool unknown')
                lt = truth(left)
                if op == '&&' and not lt:
                    return make_scalar('bool', False)
                if op == '||' and lt:
                    return make_scalar('bool', True)
                right = self.eval_expr(expr[3])
                if is_unknown(right):
                    raise InvalidProgram('bool unknown')
                return make_scalar('bool', truth(right))
            left = self.eval_expr(expr[2])
            right = self.eval_expr(expr[3])
            try:
                result = apply_binary(op, left, right)
            except Unknown as error:
                raise InvalidProgram(str(error))
            if is_unknown(result):
                raise InvalidProgram('unknown arithmetic')
            return result
        if kind == 'ternary':
            cond = self.eval_expr(expr[1])
            if is_unknown(cond):
                raise InvalidProgram('ternary condition')
            chosen = expr[2] if truth(cond) else expr[3]
            return self.eval_expr(chosen)
        if kind == 'comma':
            self.eval_expr(expr[1])
            return self.eval_expr(expr[2])
        if kind == 'assign':
            op = expr[1]
            ref = self.lvalue(expr[2])
            rhs = self.eval_expr(expr[3])
            if op == '=':
                old = ref.get()
                if not is_unknown(old) and isinstance(old, Val) and isinstance(rhs, Val):
                    val = self.coerce_assign(rhs, old.ty)
                else:
                    val = rhs
                ref.set(val)
                return val
            old = ref.get()
            if is_unknown(old) or is_unknown(rhs):
                raise InvalidProgram('compound unknown')
            bin_op = op[:-1]
            try:
                result = apply_binary(bin_op, old, rhs)
            except Unknown as error:
                raise InvalidProgram(str(error))
            ref.set(result)
            return result
        if kind == 'call':
            return self.eval_call(expr[1], expr[2])
        if kind == 'field':
            base = self.eval_expr(expr[1])
            try:
                result = apply_field(base, expr[2], self.structs)
            except Unknown as error:
                raise InvalidProgram(str(error))
            return result
        if kind == 'index':
            base = self.eval_expr(expr[1])
            idx = self.eval_expr(expr[2])
            if isinstance(base, ArrayVal):
                if is_unknown(idx):
                    raise InvalidProgram('array index unknown')
                i = int(idx.data[0])
                if i < 0 or i >= len(base.items):
                    raise InvalidProgram('array index')
                return base.items[i]
            try:
                return apply_index(base, idx, self.structs)
            except Unknown as error:
                raise InvalidProgram(str(error))
        raise SeamUnsupported('expression ' + kind)

    def eval_call(self, name, arg_exprs):
        tyname = TYPE_ALIASES.get(name, name)
        struct_name = tyname.split(':', 1)[1] if tyname.startswith('struct:') else (tyname if tyname in self.structs else None)
        if struct_name is not None:
            args = [self.eval_expr(arg) for arg in arg_exprs]
            try:
                return construct_val('struct:' + struct_name, args, self.structs)
            except Unknown as error:
                raise InvalidProgram(str(error))
        if tyname in BUILTIN_TYPES and not tyname.startswith('sampler') and tyname != 'void':
            args = [self.eval_expr(arg) for arg in arg_exprs]
            try:
                return construct_val(tyname, args, self.structs)
            except Unknown as error:
                raise InvalidProgram(str(error))
        if name in self.prog.functions:
            candidates = self.prog.functions[name]
            for ret_ty, params, body in candidates:
                if body is None or len(params) != len(arg_exprs):
                    continue
                if name in self.call_stack:
                    raise InvalidProgram('recursion')
                self.call_stack.append(name)
                param_cells = []
                for (quals, pty, pname, array_ast), arg_expr in zip(params, arg_exprs):
                    pty = TYPE_ALIASES.get(pty, pty)
                    pqual = quals['qual']
                    alen = None
                    if array_ast is not None:
                        size_val = self.eval_expr(array_ast)
                        if is_unknown(size_val) or base_kind(size_val.ty) != 'int':
                            raise InvalidProgram('param array size')
                        alen = int(size_val.data[0])
                    if 'out' in pqual or 'inout' in pqual:
                        ref = self.lvalue(arg_expr)
                        old = ref.get()
                        if 'inout' in pqual:
                            cell_val = old
                        else:
                            cell_val = default_val(pty, self.structs)
                        if alen is not None:
                            if 'inout' in pqual and isinstance(cell_val, ArrayVal):
                                cell_val = ArrayVal(pty, list(cell_val.items))
                            else:
                                cell_val = ArrayVal(pty, [default_val(pty, self.structs) for _ in range(alen)])
                        param_cells.append((pname, pty, cell_val, ref, pqual))
                    else:
                        val = self.eval_expr(arg_expr)
                        if alen is not None:
                            if not isinstance(val, ArrayVal):
                                raise InvalidProgram('array param')
                            val = ArrayVal(pty, list(val.items))
                        else:
                            val = self.coerce_assign(val, pty)
                        param_cells.append((pname, pty, val, None, pqual))
                self.env.push()
                local_cells = {}
                for pname, pty, val, ref, pqual in param_cells:
                    if pname is None:
                        continue
                    cell = VarCell(val)
                    local_cells[pname] = (cell, ref)
                    self.env.define(pname, cell)
                result = default_val(TYPE_ALIASES.get(ret_ty, ret_ty), self.structs)
                try:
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
                return fcheck(result)
        args = [self.eval_expr(arg) for arg in arg_exprs]
        if self.vertex and name in ('texture', 'texture2D', 'textureCube') and len(args) == 3:
            raise InvalidProgram('vertex texture bias')
        try:
            return builtin_call(name, args)
        except Unknown as error:
            raise InvalidProgram(str(error))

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
                    if is_unknown(size_val) or base_kind(size_val.ty) != 'int':
                        raise InvalidProgram('array size')
                    size = int(size_val.data[0])
                    if size < 0 or size > 256:
                        raise InvalidProgram('array size')
                    arr = ArrayVal(ty_norm, [default_val(ty_norm, self.structs) for _ in range(size)])
                    if init is not None:
                        init_val = self.eval_expr(init)
                        if not isinstance(init_val, ArrayVal) or len(init_val.items) != size:
                            raise InvalidProgram('array init')
                        arr = ArrayVal(ty_norm, list(init_val.items))
                    self.env.define(name, VarCell(arr))
                else:
                    val = default_val(ty_norm, self.structs)
                    if init is not None:
                        val = self.coerce_assign(self.eval_expr(init), ty_norm)
                    self.env.define(name, VarCell(val))
        elif kind == 'expr':
            self.eval_expr(stmt[1])
        elif kind == 'if':
            cond = self.eval_expr(stmt[1])
            if is_unknown(cond):
                raise InvalidProgram('if condition')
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
                            raise InvalidProgram('for condition')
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
                else:
                    raise InvalidProgram('loop limit')
            finally:
                self.env.pop()
        elif kind == 'while':
            cond, body = stmt[1], stmt[2]
            count = 0
            while count < 8192:
                count += 1
                cv = self.eval_expr(cond)
                if is_unknown(cv):
                    raise InvalidProgram('while condition')
                if not truth(cv):
                    break
                try:
                    self.exec_stmt(body)
                except ContinueSignal:
                    pass
                except BreakSignal:
                    break
            else:
                raise InvalidProgram('loop limit')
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
                if is_unknown(cv):
                    raise InvalidProgram('do condition')
                if not truth(cv):
                    break
            else:
                raise InvalidProgram('loop limit')
        elif kind == 'return':
            value = self.eval_expr(stmt[1]) if stmt[1] is not None else None
            if value is not None:
                fcheck(value)
            raise ReturnSignal(value)
        elif kind == 'break':
            raise BreakSignal()
        elif kind == 'continue':
            raise ContinueSignal()
        elif kind == 'discard':
            self.discarded = True
            raise DiscardSignal()
        elif kind == 'empty':
            return
        else:
            raise SeamUnsupported('statement ' + kind)

    def run_main(self):
        self.initialize()
        if 'main' not in self.prog.functions:
            raise InvalidProgram('no main')
        body = self.prog.functions['main'][0][2]
        if body is None:
            raise InvalidProgram('no body')
        try:
            self.exec_stmt(body)
        except ReturnSignal:
            pass
        except DiscardSignal:
            return None
        return self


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
    return values


def attr_bits_for_location(fields, location):
    for layout in fields['layouts']:
        if layout[0] == location:
            return layout
    return None


def draw_vertex_rows(fields):
    if fields['indices']:
        sentinel = 255 if fields['index_type'] == 0 else 65535
        rows = sorted({index for index in fields['indices'] if index != sentinel})
    else:
        rows = list(range(fields['vertex_count']))
    return rows


def stage_const_env(items, structs=None):
    env = ConstEnv(structs if structs is not None else collect_structs(items))
    for item in items:
        if item[0] != 'decl':
            continue
        _, _ty, quals, decls = item
        if 'const' not in quals['qual']:
            continue
        for name, array_expr, init in decls:
            if array_expr is not None or init is None:
                continue
            value = const_eval(init, env)
            if value is not None:
                env.define(name, value)
    return env


def stage_array_len(array_expr, env):
    if array_expr is None:
        return None
    value = const_eval(array_expr, env)
    if value is None or is_unknown(value) or base_kind(value.ty) != 'int':
        raise InvalidProgram('array size')
    length = int(value.data[0])
    if length < 0 or length > 256:
        raise InvalidProgram('array size')
    return length


def find_stage_ins(items, qualifiers, structs=None):
    result = []
    env = stage_const_env(items, structs)
    for item in items:
        if item[0] != 'decl':
            continue
        ty, quals, decls_list = item[1], item[2], item[3]
        if qualifiers & quals['qual']:
            for name, array_expr, _init in decls_list:
                result.append((name, TYPE_ALIASES.get(ty, ty),
                               stage_array_len(array_expr, env), quals.get('location')))
    return result


def fetch_attr_column(fields, location, row, instance):
    layout = attr_bits_for_location(fields, location)
    if layout is None:
        return [0.0, 0.0, 0.0, 1.0]
    attr_row = instance // layout[4] if layout[4] > 0 else row
    return fetch_location_value(fields, layout, attr_row)


def evaluate_vertex_values(items, structs, program, fields, uniforms, fragment_in_names, instance):
    attrs_in = find_stage_ins(items, {'in', 'attribute'}, structs)
    rows = draw_vertex_rows(fields)
    vertices = {}
    for row in rows:
        locations = {}
        attr_vals = {}
        for _name, ty, alen, location in attrs_in:
            if location is None:
                continue
            if alen is not None:
                attr_vals[location] = ArrayVal(ty, [default_attr_val(ty) for _ in range(alen)])
            elif ty.startswith('mat'):
                n = int(ty[3:])
                data = []
                for column in range(n):
                    vals = fetch_attr_column(fields, location + column, row, instance)
                    data.extend(f32(v) for v in vals[:n])
                attr_vals[location] = Val(ty, data)
            elif ty in ('float', 'vec2', 'vec3', 'vec4'):
                if attr_bits_for_location(fields, location) is None:
                    vals = [0.0, 0.0, 0.0, 1.0]
                else:
                    vals = fetch_attr_column(fields, location, row, instance)
                attr_vals[location] = make_vec('float', ty_len(ty), vals[:ty_len(ty)])
            else:
                attr_vals[location] = default_val(ty, structs)
        interp = Interpreter(items, True, uniforms, attrs=attr_vals, instance=instance,
                             structs=structs, program=program)
        if interp.run_main() is None:
            raise InvalidProgram('vertex discard')
        pos_cell = interp.env.lookup('gl_Position')
        pos = pos_cell.val if isinstance(pos_cell, VarCell) else default_val('vec4', structs)
        if is_unknown(pos) or not isinstance(pos, Val) or len(pos.data) != 4:
            pos = default_val('vec4', structs)
        if has_nonfinite(pos):
            raise SeamRefusal('non-finite clip')
        fcheck(pos)
        varyings = {}
        for name, ty, alen, cell in interp.declared_outs:
            if name in fragment_in_names:
                val = cell.val
                fcheck(val)
                varyings[name] = val
        size_cell = interp.env.lookup('gl_PointSize')
        point_size = size_cell.val if isinstance(size_cell, VarCell) else Val('float', [1.0])
        fcheck(point_size)
        size = f32(point_size.data[0]) if isinstance(point_size, Val) and point_size.data else 1.0
        vertices[row] = (pos, varyings, size)
    return vertices


def i32wrap(value):
    value &= 0xFFFFFFFF
    return value - 0x100000000 if value >= 0x80000000 else value


def rf32(value):
    return f32(value)


def rfadd(a, b):
    return f32(a + b)


def rfsub(a, b):
    return f32(a - b)


def rfmul(a, b):
    return f32(a * b)


def rfdiv(a, b):
    return float_binary('/', a, b)


def reciprocal_or_one(value):
    value = f32(value)
    return 1.0 if value == 0.0 else rfdiv(1.0, value)


def project_clip(clip):
    rw = reciprocal_or_one(clip[3])
    out = []
    for component in (clip[0], clip[1]):
        value = rfadd(f32(7.5), rfmul(rfmul(component, rw), f32(8.0)))
        value = rfmul(value, f32(16.0))
        if math.isnan(value):
            out.append(0)
        elif value >= 2147483647.0:
            out.append(2147483647)
        elif value <= -2147483648.0:
            out.append(-2147483648)
        else:
            out.append(int(round(value)))
    return out


def clip_polygon(corners):
    polygon = [[f32(v) for v in corner] for corner in corners]
    for axis, sign in ((2, 1.0), (2, -1.0), (0, 1.0), (0, -1.0), (1, -1.0), (1, 1.0)):
        def distance(vertex):
            return rfadd(vertex[3], rfmul(sign, vertex[axis]))
        if all(distance(vertex) >= 0.0 for vertex in polygon):
            continue
        following = []
        count = len(polygon)
        for index in range(count):
            a = polygon[index]
            b = polygon[(index + 1) % count]
            da = distance(a)
            db = distance(b)
            if da >= 0.0:
                following.append(a)
            if (da < 0.0 and db > 0.0) or (da > 0.0 and db < 0.0):
                inv = rfdiv(1.0, rfsub(db, da))
                following.append([
                    rfmul(rfsub(rfmul(db, a[k]), rfmul(da, b[k])), inv)
                    for k in range(4)
                ])
        polygon = following
    return [project_clip(vertex) for vertex in polygon]


def covers_pixel(polygon, x, y):
    inside = False
    count = len(polygon)
    for index in range(count):
        ax, ay = polygon[index]
        bx, by = polygon[(index + 1) % count]
        if (ay > y) != (by > y):
            side = (bx - ax) * (y - ay) - (by - ay) * (x - ax)
            if (side > 0 and by > ay) or (side < 0 and by < ay):
                inside = not inside
    return inside


def setup_plane(vertices, mode, near=0.0, far=1.0):
    p = [project_clip(vertex[0]) for vertex in vertices]
    w = [f32(vertex[0][3]) for vertex in vertices]
    values = [vertex[1] for vertex in vertices]
    y = [f32(vertex[0][1]) for vertex in vertices]
    min_y = min(y)
    first = (2 + (1 if min_y == y[0] else 0) + 2 * (1 if min_y == y[1] else 0)) % 3
    if mode == 'lines':
        x, y_value = p[1]
        p[2] = [
            i32wrap(x + i32wrap(y_value - p[0][1])),
            i32wrap(y_value + i32wrap(p[0][0] - x)),
        ]
    max_w = max(w)
    if mode == 'lines' or mode == 'points':
        a = 0
    else:
        a = (first + (1 if max_w == w[(first + 1) % 3] else 0)
             + 2 * (1 if max_w == w[(first + 2) % 3] else 0)) % 3
    b = (a + 1) % 3
    c = (a + 2) % 3

    def delta(index):
        return [
            rfdiv(rf32(i32wrap(p[index][j] - p[a][j])), f32(16.0))
            for j in (0, 1)
        ]

    u, v = delta(b)
    s, t = delta(c)
    x1 = rfmul(w[b], u)
    y1 = rfmul(w[b], v)
    x2 = rfmul(w[c], s)
    y2 = rfmul(w[c], t)
    area = rfsub(rfmul(x1, y2), rfmul(x2, y1))
    inv = 0.0 if area == 0.0 else rfdiv(1.0, area)
    r = reciprocal_or_one(w[a])
    inv_r = rfmul(inv, r)
    dx = [
        rfmul(rfsub(rfmul(y1, w[c]), rfmul(y2, w[b])), inv_r),
        rfmul(y2, inv),
        rfmul(-y1, inv),
    ]
    dy = [
        rfmul(rfsub(rfmul(x2, w[b]), rfmul(x1, w[c])), inv_r),
        rfmul(-x2, inv),
        rfmul(x1, inv),
    ]
    coefficients = [[
        rfadd(rfadd(dx[0], dx[1]), dx[2]),
        rfadd(rfadd(dy[0], dy[1]), dy[2]),
        r,
    ]]
    for index in range(len(values[a])):
        coefficients.append([
            rfadd(rfadd(rfmul(values[a][index], dx[0]), rfmul(values[b][index], dx[1])),
                  rfmul(values[c][index], dx[2])),
            rfadd(rfadd(rfmul(values[a][index], dy[0]), rfmul(values[b][index], dy[1])),
                  rfmul(values[c][index], dy[2])),
            rfmul(values[a][index], r),
        ])
    z_values = [
        rfmul(rfmul(rfadd(vertex[0][2], vertex[0][3]), 0.5), reciprocal_or_one(vertex[0][3]))
        for vertex in vertices
    ]
    if mode == 'points':
        d_value = 0.0
    else:
        denominator = rfsub(rfmul(u, t), rfmul(s, v))
        d_value = rfdiv(rfsub(f32(far), f32(near)), denominator)
    z1 = rfsub(z_values[b], z_values[a])
    z2 = rfsub(z_values[c], z_values[a])
    depth = [
        rfmul(rfsub(rfmul(t, z1), rfmul(v, z2)), d_value),
        rfmul(rfsub(rfmul(u, z2), rfmul(s, z1)), d_value),
        rfadd(rfmul(z_values[a], rfsub(f32(far), f32(near))), f32(near)),
    ]
    return {'origin': p[a], 'depth': depth, 'coefficients': coefficients}


def plane_eval(coefficient, x, y):
    return f32(f32(x * coefficient[0]) + f32(coefficient[2] + f32(y * coefficient[1])))


def plane_at(plane, center_x, center_y):
    origin = plane['origin']
    x = f32(f32(i32wrap(center_x - origin[0])) / 16.0)
    y = f32(f32(i32wrap(center_y - origin[1])) / 16.0)
    coefficients = plane['coefficients']
    c0 = coefficients[0]
    inv_w = f32(f32(x * c0[0]) + f32(c0[2] + f32(y * c0[1])))
    rhw = rfdiv(1.0, inv_w)
    depth = plane['depth']
    z_value = f32(f32(x * depth[0]) + f32(depth[2] + f32(y * depth[1])))
    inputs = []
    for coefficient in coefficients[1:]:
        value = f32(f32(x * coefficient[0]) + f32(coefficient[2] + f32(y * coefficient[1])))
        inputs.append(f32(value * rhw))
    return z_value, inv_w, inputs


def flatten_varying_value(ty, value, flat):
    if isinstance(value, ArrayVal):
        for item in value.items:
            flatten_varying_value(ty, item, flat)
        return
    if isinstance(value, Val):
        if base_kind(ty) == 'float':
            flat.extend(f32(v) for v in value.data[:ty_len(ty)])
        elif base_kind(ty) == 'int':
            flat.extend(struct.unpack('<f', struct.pack('<I', s32(v) & 0xFFFFFFFF))[0]
                        for v in value.data[:ty_len(ty)])
        else:
            flat.extend(f32(v) for v in value.data[:ty_len(ty)])
        return
    fcheck(value)
    flat.extend(0.0 for _ in range(ty_len(ty)))


def flatten_varyings(varying_order, varyings, structs):
    flat = []
    for name, ty, alen in varying_order:
        value = varyings.get(name)
        if value is None:
            if alen is not None:
                value = ArrayVal(ty, [default_val(ty, structs) for _ in range(alen)])
            else:
                value = default_val(ty, structs)
        flatten_varying_value(ty, value, flat)
    return flat


def expand_varying_component(ty, data):
    n = ty_len(ty)
    if base_kind(ty) == 'float' and not ty.startswith('mat'):
        return make_vec('float', n, data)
    if ty.startswith('mat'):
        return Val(ty, data)
    if base_kind(ty) == 'int':
        return make_vec('int', n, [struct.unpack('<i', struct.pack('<f', f32(v)))[0] for v in data])
    if base_kind(ty) == 'bool':
        return make_vec('bool', n, [1 if v != 0 else 0 for v in data])
    return default_val(ty)


def expand_varyings(varying_order, inputs):
    varyings = {}
    offset = 0
    for name, ty, alen in varying_order:
        n = ty_len(ty)
        count = alen if alen is not None else 1
        items = []
        for _ in range(count):
            data = inputs[offset:offset + n]
            offset += n
            items.append(expand_varying_component(ty, data))
        if alen is not None:
            varyings[name] = ArrayVal(ty, items)
        else:
            varyings[name] = items[0]
    return varyings


def run_fragment(fields, items_fs, structs_fs, program_fs, uniforms, fragment_used, varying_order,
                 varyings, frag_coord, point_coord, front_facing):
    fcheck(frag_coord)
    fcheck(point_coord)
    for _name, ty, alen in fragment_used:
        value = varyings.get(_name)
        if value is not None:
            fcheck(value)
    interp = Interpreter(items_fs, False, uniforms, varyings=varyings,
                         frag_coord=frag_coord, point_coord=point_coord,
                         front_facing=front_facing, structs=structs_fs, program=program_fs)
    result = interp.run_main()
    if result is not None:
        for _name, _ty, _alen, cell in interp.declared_frag_outs:
            fcheck(cell.val)
        legacy = interp.env.lookup('gl_FragColor')
        if isinstance(legacy, VarCell):
            fcheck(legacy.val)


def fill_primitive(fragment_state, vertices, mode, corners):
    polygon = clip_polygon(corners)
    if len(polygon) < 3:
        return
    varying_order = fragment_state['varying_order']
    structs_fs = fragment_state['structs_fs']
    flat_values = [flatten_varyings(varying_order, vertex[1], structs_fs) for vertex in vertices]
    plane_vertices = [(vertices[i][0].data, flat_values[i], vertices[i][2]) for i in range(3)]
    plane = setup_plane(plane_vertices, mode)
    if mode == 'points' or mode == 'lines':
        front_facing = True
    else:
        projected = [project_clip(vertices[i][0].data) for i in range(3)]
        dx = projected[1][0] - projected[0][0]
        dy = projected[1][1] - projected[0][1]
        ex = projected[2][0] - projected[0][0]
        ey = projected[2][1] - projected[0][1]
        front_facing = dx * ey - dy * ex >= 0
    point_info = None
    if mode == 'points':
        vertex = vertices[0]
        clip = vertex[0].data
        rw = reciprocal_or_one(clip[3])
        cx = rfadd(f32(7.5), rfmul(rfmul(clip[0], rw), f32(8.0)))
        cy = rfadd(f32(7.5), rfmul(rfmul(clip[1], rw), f32(8.0)))
        size = min_sw(max_sw(f32(vertex[2]), f32(1.0)), f32(1023.0))
        point_info = (cx, cy, size)
    for py in range(16):
        for px in range(16):
            center_x = 16 * px
            center_y = 16 * py
            if not covers_pixel(polygon, center_x, center_y):
                continue
            z_value, inv_w, inputs = plane_at(plane, center_x, center_y)
            frag_coord = Val('vec4', [f32(px + 0.5), f32(py + 0.5), z_value, inv_w])
            if point_info is not None:
                cx, cy, size = point_info
                s = min_sw(max_sw(rfadd(f32(0.5), rfdiv(rfsub(f32(px), cx), size)), f32(0.0)), f32(1.0))
                t = min_sw(max_sw(rfsub(f32(0.5), rfdiv(rfsub(f32(py), cy), size)), f32(0.0)), f32(1.0))
                point_coord = Val('vec2', [s, t])
            else:
                point_coord = Val('vec2', [0.0, 0.0])
            varyings = expand_varyings(varying_order, inputs)
            run_fragment(
                fragment_state['fields'], fragment_state['items_fs'], structs_fs,
                fragment_state['program_fs'], fragment_state['uniforms'],
                fragment_state['fragment_used'], varying_order, varyings,
                frag_coord, point_coord, front_facing,
            )


def primitive_draws(topology, sequence):
    count = len(sequence)
    if topology == 0:
        for index in range(count):
            yield ('point', [sequence[index]])
    elif topology == 1:
        for start in range(0, count, 2):
            if start + 1 < count:
                yield ('line', [sequence[start], sequence[start + 1]])
    elif topology == 2 or topology == 3:
        for start in range(max(0, count - 1)):
            yield ('line', [sequence[start], sequence[start + 1]])
        if topology == 3 and count > 1:
            yield ('line', [sequence[count - 1], sequence[0]])
    elif topology == 4:
        for start in range(0, count, 3):
            if start + 2 < count:
                yield ('triangles', [sequence[start], sequence[start + 1], sequence[start + 2]])
    elif topology == 5:
        for index in range(max(0, count - 2)):
            triple = [sequence[index], sequence[index + 1], sequence[index + 2]]
            order = [triple[index % 2], triple[1 - index % 2], triple[2]]
            yield ('triangles', order)
    elif topology == 6:
        if count > 0:
            first = sequence[0]
            for start in range(1, max(1, count - 1)):
                if start + 1 < count:
                    yield ('triangles', [first, sequence[start], sequence[start + 1]])


def process_draw_segment(fragment_state, vertices, topology, sequence):
    for kind, rows in primitive_draws(topology, sequence):
        selected = []
        valid = True
        for row in rows:
            vertex = vertices.get(row)
            if vertex is None:
                valid = False
                break
            selected.append(vertex)
        if not valid:
            continue
        if kind == 'point':
            vertex = selected[0]
            clip = vertex[0].data
            clamped_size = min_sw(max_sw(f32(vertex[2]), f32(1.0)), f32(1023.0))
            radius = rfdiv(rfmul(clamped_size, clip[3]), f32(16.0))
            corners = []
            for u, v in ((-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)):
                corners.append([
                    rfadd(clip[0], rfmul(u, radius)),
                    rfadd(clip[1], rfmul(v, radius)),
                    clip[2],
                    clip[3],
                ])
            fill_primitive(fragment_state, [vertex, vertex, vertex], 'points', corners)
        elif kind == 'line':
            start_vertex, end_vertex = selected[0], selected[1]
            a = end_vertex[0].data
            b = start_vertex[0].data
            if a[3] <= 0.0 and b[3] <= 0.0:
                continue
            dx = rfsub(rfdiv(b[0], b[3]), rfdiv(a[0], a[3]))
            dy = rfsub(rfdiv(b[1], b[3]), rfdiv(a[1], a[3]))
            if dx == 0.0 and dy == 0.0:
                continue
            axis = 0 if ((dx > -dy) == (dx > dy)) else 1
            def offset(point, side):
                out = list(point)
                out[axis] = rfadd(out[axis], rfdiv(rfmul(side, point[3]), f32(16.0)))
                return out
            corners = [offset(a, 1.0), offset(b, 1.0), offset(b, -1.0), offset(a, -1.0)]
            fill_primitive(fragment_state, [end_vertex, start_vertex, start_vertex], 'lines', corners)
        else:
            v0, v1, v2 = selected
            corners = [list(v0[0].data), list(v1[0].data), list(v2[0].data)]
            fill_primitive(fragment_state, [v0, v1, v2], 'triangles', corners)


def run_runtime_checks(fields, items_vs, structs_vs, program_vs, items_fs, structs_fs, program_fs,
                       uniforms, fragment_used):
    if fields['instances'] == 0:
        return
    fragment_in_names = {name for name, _ty, _alen in fragment_used}
    rows = draw_vertex_rows(fields)
    if fields['indices']:
        sentinel = 255 if fields['index_type'] == 0 else 65535
        segments = []
        current = []
        for index in fields['indices']:
            if index == sentinel:
                if current:
                    segments.append(current)
                    current = []
            else:
                current.append(index)
        if current:
            segments.append(current)
    elif fields['vertex_count'] > 0:
        segments = [list(range(fields['vertex_count']))]
    else:
        segments = []
    if not rows:
        return
    varying_order = sorted(fragment_used, key=lambda entry: entry[0])
    fragment_state = {
        'fields': fields, 'items_fs': items_fs, 'structs_fs': structs_fs,
        'program_fs': program_fs, 'uniforms': uniforms,
        'fragment_used': fragment_used, 'varying_order': varying_order,
    }
    for instance in range(fields['instances']):
        vertices = evaluate_vertex_values(items_vs, structs_vs, program_vs, fields,
                                          uniforms, fragment_in_names, instance)
        for segment in segments:
            process_draw_segment(fragment_state, vertices, fields['topology'], segment)


BUILTIN_FUNCTIONS = {
    'radians', 'degrees', 'sin', 'cos', 'tan', 'asin', 'acos', 'atan',
    'exp', 'log', 'exp2', 'log2', 'sqrt', 'inversesqrt', 'abs', 'sign',
    'floor', 'ceil', 'fract', 'length', 'normalize', 'dFdx', 'dFdy', 'fwidth',
    'pow', 'distance', 'dot', 'reflect', 'mod', 'min', 'max', 'step', 'cross',
    'matrixCompMult', 'clamp', 'mix', 'smoothstep', 'faceforward', 'refract',
    'lessThan', 'lessThanEqual', 'greaterThan', 'greaterThanEqual',
    'equal', 'notEqual', 'any', 'all', 'not',
    'texture', 'texture2D', 'texture2DProj', 'texture2DLod', 'texture2DProjLod',
    'textureCube', 'textureCubeLod',
}
SCALAR_OF = {'vec2': 'float', 'vec3': 'float', 'vec4': 'float',
             'ivec2': 'int', 'ivec3': 'int', 'ivec4': 'int',
             'bvec2': 'bool', 'bvec3': 'bool', 'bvec4': 'bool'}


def static_builtin_return(name, arg_types):
    if name == 'texture':
        name = 'textureCube' if arg_types and arg_types[0] == 'samplerCube' else 'texture2D'
    if name in ('length', 'distance', 'dot'):
        return 'float'
    if name == 'cross':
        return 'vec3'
    if name in ('any', 'all'):
        return 'bool'
    if name == 'not':
        return arg_types[0] if arg_types else 'any'
    if name in ('matrixCompMult',):
        return arg_types[0] if arg_types else 'any'
    if name in ('lessThan', 'lessThanEqual', 'greaterThan', 'greaterThanEqual',
                'equal', 'notEqual'):
        first = arg_types[0] if arg_types else 'any'
        if first.startswith('ivec'):
            return 'bvec' + first[4:]
        if first.startswith('vec'):
            return 'bvec' + first[3:]
        if first.startswith('bvec'):
            return first
        return 'bvec2'
    if name in ('texture2D', 'texture2DProj', 'texture2DLod', 'texture2DProjLod',
                'textureCube', 'textureCubeLod'):
        return 'vec4'
    if name in ('pow', 'atan', 'reflect', 'mod', 'min', 'max', 'step', 'clamp',
                'mix', 'smoothstep', 'faceforward', 'refract', 'radians', 'degrees',
                'sin', 'cos', 'tan', 'asin', 'acos', 'exp', 'log', 'exp2', 'log2',
                'sqrt', 'inversesqrt', 'abs', 'sign', 'floor', 'ceil', 'fract',
                'normalize'):
        for ty in arg_types:
            if ty != 'float' and ty != 'any':
                return ty
        return arg_types[0] if arg_types else 'any'
    return 'any'


class StaticEnv:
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

    def define(self, name, ty):
        self.scopes[-1][name] = ty


def static_decl_type(ty, array_expr):
    ty = TYPE_ALIASES.get(ty, ty)
    if array_expr is not None:
        return 'array:' + ty
    return ty


def static_type_of(expr, env, structs, functions, vertex):
    kind = expr[0]
    if kind == 'int':
        return 'int'
    if kind == 'float':
        return 'float'
    if kind == 'bool':
        return 'bool'
    if kind == 'ident':
        name = expr[1]
        found = env.lookup(name)
        if found is not None:
            return found
        if name in BUILTIN_CONSTANTS or name in ('gl_MaxVaryingVectors',):
            return 'int'
        if name in ('gl_DepthRange',):
            return 'struct:gl_DepthRange'
        raise InvalidProgram('undeclared ' + name)
    if kind == 'call':
        name = expr[1]
        arg_types = [static_type_of(arg, env, structs, functions, vertex) for arg in expr[2]]
        ty_norm = TYPE_ALIASES.get(name, name)
        if ty_norm in BUILTIN_TYPES and ty_norm not in ('void',) and not ty_norm.startswith('sampler'):
            return ty_norm
        if name in structs:
            return 'struct:' + name
        if ty_norm.startswith('sampler'):
            raise InvalidProgram('sampler ctor')
        if name in functions:
            candidates = functions[name]
            matching = [ret for ret, params in candidates if len(params) == len(arg_types)]
            if matching:
                return matching[0]
        if name in BUILTIN_FUNCTIONS:
            return static_builtin_return(name, arg_types)
        raise InvalidProgram('undeclared function ' + name)
    if kind == 'unary':
        op = expr[1]
        inner = static_type_of(expr[2], env, structs, functions, vertex)
        if op == '!':
            return 'bool'
        if op == '~':
            if inner not in ('int', 'ivec2', 'ivec3', 'ivec4', 'any'):
                raise InvalidProgram('float bitwise')
            return inner
        return inner
    if kind == 'post':
        return static_type_of(expr[2], env, structs, functions, vertex)
    if kind == 'binary':
        op = expr[1]
        left = static_type_of(expr[2], env, structs, functions, vertex)
        right = static_type_of(expr[3], env, structs, functions, vertex)
        if op in ('==', '!=', '<', '<=', '>', '>=', '&&', '||', '^^'):
            return 'bool'
        if op == '%':
            if left not in ('int', 'ivec2', 'ivec3', 'ivec4', 'any') or right not in ('int', 'ivec2', 'ivec3', 'ivec4', 'any'):
                raise InvalidProgram('float modulo')
            return left
        if op in ('&', '|', '^', '<<', '>>'):
            if ((left not in ('int', 'ivec2', 'ivec3', 'ivec4', 'any')
                 and not left.startswith('ivec'))
                or (right not in ('int', 'ivec2', 'ivec3', 'ivec4', 'any')
                    and not right.startswith('ivec'))):
                raise InvalidProgram('float bitwise')
            return left
        if op in ('+', '-', '*', '/'):
            if 'any' in (left, right):
                return 'any'
            if left.startswith('mat'):
                if right == 'float' or right == left:
                    return left
                if right.startswith('vec') and right[3:] == left[3:]:
                    return right
                return left if left == right else 'any'
            if right.startswith('mat'):
                if left == 'float' or left == right:
                    return right
                if left.startswith('vec') and left[3:] == right[3:]:
                    return left
                return right if left == right else 'any'
            if left.startswith('ivec') or right.startswith('ivec'):
                return left if left.startswith('ivec') else right
            if left == 'int' and right == 'int':
                return 'int'
            return 'float'
        return 'any'
    if kind == 'ternary':
        static_type_of(expr[1], env, structs, functions, vertex)
        yes = static_type_of(expr[2], env, structs, functions, vertex)
        no = static_type_of(expr[3], env, structs, functions, vertex)
        return yes if yes == no else (yes if no == 'any' else (no if yes == 'any' else yes))
    if kind == 'assign':
        op = expr[1]
        left = static_type_of(expr[2], env, structs, functions, vertex)
        right = static_type_of(expr[3], env, structs, functions, vertex)
        if op == '%=':
            if left not in ('int', 'ivec2', 'ivec3', 'ivec4', 'any') or right not in ('int', 'ivec2', 'ivec3', 'ivec4', 'any'):
                raise InvalidProgram('float modulo assign')
        return left
    if kind == 'comma':
        static_type_of(expr[1], env, structs, functions, vertex)
        return static_type_of(expr[2], env, structs, functions, vertex)
    if kind == 'field':
        base = static_type_of(expr[1], env, structs, functions, vertex)
        field = expr[2]
        if base == 'any':
            return 'any'
        if base in ('float', 'int', 'bool'):
            raise InvalidProgram('field on scalar')
        if base.startswith('struct:'):
            name = base.split(':', 1)[1]
            fields = structs.get(name)
            if fields is None:
                if name == 'gl_DepthRange':
                    return 'float' if field in ('near', 'far', 'diff') else 'any'
                return 'any'
            for fname, fty, alen in fields:
                if fname == field:
                    return ('array:' + fty) if alen is not None else fty
            raise InvalidProgram('unknown field')
        if base.startswith(('vec', 'ivec', 'bvec')):
            scalar = SCALAR_OF.get(base)
            if scalar is None:
                scalar = {'vec2': 'float', 'vec3': 'float', 'vec4': 'float',
                          'ivec2': 'int', 'ivec3': 'int', 'ivec4': 'int',
                          'bvec2': 'bool', 'bvec3': 'bool', 'bvec4': 'bool'}.get(base, 'any')
            if len(field) == 1:
                return scalar
            prefix = 'vec' if scalar == 'float' else ('ivec' if scalar == 'int' else 'bvec')
            return prefix + str(len(field))
        return 'any'
    if kind == 'index':
        base = static_type_of(expr[1], env, structs, functions, vertex)
        static_type_of(expr[2], env, structs, functions, vertex)
        if base == 'any':
            return 'any'
        if base.startswith('array:'):
            return base[6:]
        if base.startswith('mat'):
            return 'vec' + base[3:]
        if base in SCALAR_OF:
            return SCALAR_OF[base]
        raise InvalidProgram('index type')
    raise SeamUnsupported('static expression ' + kind)


def static_walk_stmt(stmt, env, structs, functions, vertex):
    kind = stmt[0]
    if kind == 'block':
        env.push()
        try:
            for child in stmt[1]:
                static_walk_stmt(child, env, structs, functions, vertex)
        finally:
            env.pop()
        return
    if kind == 'decl':
        _, ty, _quals, decls = stmt
        for name, array_expr, init in decls:
            if array_expr is not None:
                static_type_of(array_expr, env, structs, functions, vertex)
            if init is not None:
                static_type_of(init, env, structs, functions, vertex)
            env.define(name, static_decl_type(ty, array_expr))
        return
    if kind == 'expr':
        static_type_of(stmt[1], env, structs, functions, vertex)
        return
    if kind == 'if':
        static_type_of(stmt[1], env, structs, functions, vertex)
        static_walk_stmt(stmt[2], env, structs, functions, vertex)
        if stmt[3] is not None:
            static_walk_stmt(stmt[3], env, structs, functions, vertex)
        return
    if kind == 'for':
        _, init, cond, step, body = stmt
        if init is None or init[0] != 'decl':
            raise InvalidProgram('for init')
        _, ity, iquals, idecls = init
        ity = TYPE_ALIASES.get(ity, ity)
        if (iquals['qual'] or len(idecls) != 1 or ity not in ('int', 'float')
                or idecls[0][1] is not None or idecls[0][2] is None):
            raise InvalidProgram('for init decl')
        loop_name = idecls[0][0]
        if (cond is None or cond[0] != 'binary'
                or cond[1] not in ('<', '<=', '>', '>=', '==', '!=')
                or cond[2] != ('ident', loop_name)):
            raise InvalidProgram('for condition')
        if step is None:
            raise InvalidProgram('for step')
        if step[0] in ('post', 'unary') and step[1] in ('++', '--') and step[2] == ('ident', loop_name):
            pass
        elif (step[0] == 'assign' and step[1] in ('+=', '-=') and step[2] == ('ident', loop_name)):
            pass
        else:
            raise InvalidProgram('for step expr')
        env.push()
        try:
            static_walk_stmt(init, env, structs, functions, vertex)
            static_type_of(cond, env, structs, functions, vertex)
            static_type_of(step, env, structs, functions, vertex)
            static_walk_stmt(body, env, structs, functions, vertex)
        finally:
            env.pop()
        return
    if kind == 'while':
        static_type_of(stmt[1], env, structs, functions, vertex)
        static_walk_stmt(stmt[2], env, structs, functions, vertex)
        return
    if kind == 'do':
        static_walk_stmt(stmt[1], env, structs, functions, vertex)
        static_type_of(stmt[2], env, structs, functions, vertex)
        return
    if kind == 'return':
        if stmt[1] is not None:
            static_type_of(stmt[1], env, structs, functions, vertex)
        return
    if kind in ('break', 'continue', 'discard', 'empty'):
        return
    raise SeamUnsupported('static statement ' + kind)


def static_program_validate(items, vertex):
    structs = collect_structs(items)
    functions = {}
    for item in items:
        if item[0] in ('func', 'proto'):
            _, ret_ty, name, params = item[:4]
            param_types = [TYPE_ALIASES.get(p[1], p[1]) for p in params]
            for idx in range(len(params)):
                if params[idx][3] is not None:
                    param_types[idx] = 'array:' + param_types[idx]
            functions.setdefault(name, []).append((TYPE_ALIASES.get(ret_ty, ret_ty), param_types))
    env = StaticEnv()
    for name, val in BUILTIN_CONSTANTS.items():
        env.define(name, 'int')
    env.define('gl_MaxVaryingVectors', 'int')
    env.define('gl_DepthRange', 'struct:gl_DepthRange')
    if vertex:
        env.define('gl_Position', 'vec4')
        env.define('gl_PointSize', 'float')
        env.define('gl_InstanceID', 'int')
    else:
        env.define('gl_FragColor', 'vec4')
        env.define('gl_FragData', 'array:vec4')
        env.define('gl_FragCoord', 'vec4')
        env.define('gl_FrontFacing', 'bool')
        env.define('gl_PointCoord', 'vec2')
    for item in items:
        kind = item[0]
        if kind == 'struct':
            continue
        if kind == 'decl':
            _, ty, _quals, decls = item
            for name, array_expr, init in decls:
                if array_expr is not None:
                    static_type_of(array_expr, env, structs, functions, vertex)
                if init is not None:
                    static_type_of(init, env, structs, functions, vertex)
                env.define(name, static_decl_type(ty, array_expr))
        elif kind in ('func', 'proto'):
            _, ret_ty, name, params = item[:4]
            body = item[4] if kind == 'func' else None
            if body is None:
                continue
            env.push()
            builtin_names = ['gl_Position', 'gl_PointSize', 'gl_InstanceID', 'gl_FragColor',
                             'gl_FragData', 'gl_FragCoord', 'gl_FrontFacing', 'gl_PointCoord',
                             'gl_DepthRange', 'gl_MaxVaryingVectors'] + list(BUILTIN_CONSTANTS)
            env.scopes[-1].update({n: env.lookup(n) for n in builtin_names if env.lookup(n) is not None})
            for pquals, pty, pname, parr in params:
                if pname is not None:
                    ty_norm = TYPE_ALIASES.get(pty, pty)
                    if parr is not None:
                        ty_norm = 'array:' + ty_norm
                    env.define(pname, ty_norm)
            try:
                static_walk_stmt(body, env, structs, functions, vertex)
            finally:
                env.pop()
    return True


def link_varying_refusal(items_vs, items_fs, program_fs, structs_vs, structs_fs):
    vertex_outs = {}
    env_vs = stage_const_env(items_vs, structs_vs)
    for item in items_vs:
        if item[0] != 'decl':
            continue
        ty, quals, decls = item[1], item[2], item[3]
        if not (quals['qual'] & {'out', 'varying'}):
            continue
        for name, array_expr, _init in decls:
            vertex_outs[name] = (TYPE_ALIASES.get(ty, ty), stage_array_len(array_expr, env_vs))
    env_fs = stage_const_env(items_fs, structs_fs)
    for item in items_fs:
        if item[0] != 'decl':
            continue
        ty, quals, decls = item[1], item[2], item[3]
        if not (quals['qual'] & {'in', 'varying'}):
            continue
        for name, array_expr, _init in decls:
            if name not in program_fs.used:
                continue
            if name not in vertex_outs:
                return True
            vty, valen = vertex_outs[name]
            fty = TYPE_ALIASES.get(ty, ty)
            falen = stage_array_len(array_expr, env_fs)
            if vty != fty or valen != falen:
                return True
    return False


def parse_number_float(text):
    return parse_number(text)


OUTSIDE_SUBSET_IDENTS = {
    'uint', 'uvec2', 'uvec3', 'uvec4',
    'switch', 'case', 'default',
    'centroid', 'flat', 'smooth', 'noperspective',
    'attribute', 'varying',
    'gl_FragColor', 'gl_FragData', 'gl_MaxVaryingVectors',
    'gl_VertexID', 'gl_FragDepth',
    'while', 'do', 'dFdx', 'dFdy', 'fwidth', 'atanh',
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


ESSL3_KEYWORDS = {
    'const', 'uniform', 'layout', 'centroid', 'flat', 'smooth',
    'break', 'continue', 'do', 'for', 'while', 'switch', 'case', 'default',
    'if', 'else', 'in', 'out', 'inout',
    'float', 'int', 'void', 'bool', 'true', 'false',
    'invariant', 'discard', 'return',
    'mat2', 'mat3', 'mat4',
    'mat2x2', 'mat2x3', 'mat2x4',
    'mat3x2', 'mat3x3', 'mat3x4',
    'mat4x2', 'mat4x3', 'mat4x4',
    'vec2', 'vec3', 'vec4',
    'ivec2', 'ivec3', 'ivec4',
    'bvec2', 'bvec3', 'bvec4',
    'uint', 'uvec2', 'uvec3', 'uvec4',
    'lowp', 'mediump', 'highp', 'precision',
    'sampler2D', 'sampler3D', 'samplerCube',
    'sampler2DShadow', 'samplerCubeShadow',
    'sampler2DArray', 'sampler2DArrayShadow',
    'isampler2D', 'isampler3D', 'isamplerCube', 'isampler2DArray',
    'usampler2D', 'usampler3D', 'usamplerCube', 'usampler2DArray',
    'struct',
}
ESSL3_SUPPORTED_KEYWORDS = {
    'const', 'uniform', 'break', 'continue', 'do', 'for', 'while',
    'if', 'else', 'in', 'out', 'inout',
    'float', 'int', 'void', 'bool', 'true', 'false',
    'invariant', 'discard', 'return',
    'mat2', 'mat3', 'mat4',
    'mat2x2', 'mat3x3', 'mat4x4',
    'vec2', 'vec3', 'vec4',
    'ivec2', 'ivec3', 'ivec4',
    'bvec2', 'bvec3', 'bvec4',
    'lowp', 'mediump', 'highp', 'precision',
    'sampler2D', 'samplerCube', 'struct',
}
ESSL3_RESERVED = {
    'attribute', 'varying', 'coherent', 'volatile', 'restrict', 'readonly',
    'writeonly', 'resource', 'atomic_uint', 'noperspective', 'patch', 'sample',
    'subroutine', 'common', 'partition', 'active', 'asm', 'class', 'union',
    'enum', 'typedef', 'template', 'this', 'goto', 'inline', 'noinline',
    'public', 'static', 'extern', 'external', 'interface', 'long', 'short',
    'double', 'half', 'fixed', 'unsigned', 'superp', 'input', 'output',
    'hvec2', 'hvec3', 'hvec4', 'dvec2', 'dvec3', 'dvec4',
    'fvec2', 'fvec3', 'fvec4', 'sampler3DRect', 'filter',
    'image1D', 'image2D', 'image3D', 'imageCube',
    'iimage1D', 'iimage2D', 'iimage3D', 'iimageCube',
    'uimage1D', 'uimage2D', 'uimage3D', 'uimageCube',
    'image1DArray', 'image2DArray', 'iimage1DArray', 'iimage2DArray',
    'uimage1DArray', 'uimage2DArray',
    'image1DShadow', 'image2DShadow', 'image1DArrayShadow', 'image2DArrayShadow',
    'imageBuffer', 'iimageBuffer', 'uimageBuffer',
    'sampler1D', 'sampler1DShadow', 'sampler1DArray', 'sampler1DArrayShadow',
    'isampler1D', 'isampler1DArray', 'usampler1D', 'usampler1DArray',
    'sampler2DRect', 'sampler2DRectShadow', 'isampler2DRect', 'usampler2DRect',
    'samplerBuffer', 'isamplerBuffer', 'usamplerBuffer',
    'sampler2DMS', 'isampler2DMS', 'usampler2DMS',
    'sampler2DMSArray', 'isampler2DMSArray', 'usampler2DMSArray',
    'sizeof', 'cast', 'namespace', 'using',
}
REMOVED_TRANSLATE_CALLS = {
    'texture2D', 'texture2DProj', 'texture2DLod', 'texture2DProjLod',
    'textureCube', 'textureCubeLod',
}
BUILTIN_CONSTANT_NAMES = {
    'gl_MaxVertexAttribs', 'gl_MaxVertexUniformVectors', 'gl_MaxVertexOutputVectors',
    'gl_MaxVertexTextureImageUnits', 'gl_MaxCombinedTextureImageUnits',
    'gl_MaxTextureImageUnits', 'gl_MaxFragmentUniformVectors',
    'gl_MaxFragmentInputVectors', 'gl_MaxDrawBuffers', 'gl_MinProgramTexelOffset',
    'gl_MaxProgramTexelOffset',
}


def version_number(token):
    if token.startswith(('0x', '0X')):
        body = token[2:]
        if not body or re.fullmatch(r'[0-9a-fA-F]+', body) is None:
            return None
        return int(body, 16)
    if not token or not token.isdigit():
        return None
    return int(token)


def valid_version_line(line):
    tokens = []
    index = 0
    length = len(line)
    while index < length:
        ch = line[index]
        if ch in ' \t\r\x0b\x0c':
            index += 1
            continue
        if ch == '/' and index + 1 < length and line[index + 1] == '/':
            break
        if ch == '/' and index + 1 < length and line[index + 1] == '*':
            index += 2
            closed = False
            while index + 1 < length:
                if line[index] == '*' and line[index + 1] == '/':
                    index += 2
                    closed = True
                    break
                index += 1
            if not closed:
                return False
            continue
        if ch == '#':
            tokens.append('#')
            index += 1
            continue
        if ch.isalpha() or ch == '_':
            start = index
            index += 1
            while index < length and (line[index].isalnum() or line[index] == '_'):
                index += 1
            tokens.append(line[start:index])
            continue
        if ch.isdigit():
            start = index
            index += 1
            while index < length and (line[index].isalnum() or line[index] in '_.'):
                index += 1
            tokens.append(line[start:index])
            continue
        return False
    return (len(tokens) == 4 and tokens[0] == '#' and tokens[1] == 'version'
            and version_number(tokens[2]) == 300 and tokens[3] == 'es')


def adapter_tokens(source):
    if not source.isascii():
        return None
    tokens = []
    i = 0
    n = len(source)
    ops3 = ('<<=', '>>=')
    ops2 = ('<=', '>=', '==', '!=', '&&', '||', '^^', '++', '--', '+=', '-=',
            '*=', '/=', '%=', '&=', '^=', '|=', '<<', '>>')
    punct = '+-*/%<>=!&|^~?:;,.()[]{}'
    while i < n:
        ch = source[i]
        if ch.isspace():
            i += 1
            continue
        if ch == '/' and i + 1 < n and source[i + 1] == '/':
            i += 2
            while i < n and source[i] != '\n':
                i += 1
            continue
        if ch == '/' and i + 1 < n and source[i + 1] == '*':
            i += 2
            closed = False
            while i + 1 < n:
                if source[i] == '*' and source[i + 1] == '/':
                    i += 2
                    closed = True
                    break
                i += 1
            if not closed:
                return None
            continue
        if ch == '#':
            return None
        if ch.isalpha() or ch == '_':
            start = i
            i += 1
            while i < n and (source[i].isalnum() or source[i] == '_'):
                i += 1
            tokens.append(('Ident', source[start:i]))
            continue
        if ch.isdigit() or (ch == '.' and i + 1 < n and source[i + 1].isdigit()):
            start = i
            if ch == '0' and i + 1 < n and source[i + 1] in 'xX':
                i += 2
                while i < n and source[i] in '0123456789abcdefABCDEF':
                    i += 1
            else:
                while i < n and (source[i].isdigit() or source[i] == '.'):
                    i += 1
                if i < n and source[i] in 'eE':
                    save = i
                    i += 1
                    if i < n and source[i] in '+-':
                        i += 1
                    digits = i
                    while i < n and source[i].isdigit():
                        i += 1
                    if i == digits:
                        i = save
            tokens.append(('Number', source[start:i]))
            continue
        matched = None
        for op in ops3:
            if source.startswith(op, i):
                matched = op
                break
        if matched is None:
            for op in ops2:
                if source.startswith(op, i):
                    matched = op
                    break
        if matched is None and ch in punct:
            matched = ch
        if matched is None:
            return None
        tokens.append(('Punct', matched))
        i += len(matched)
    return tokens


def translate_valid(source, vertex):
    if not source.isascii() or len(source) > 4096:
        return False
    if '\\\n' in source or '\\\r\n' in source:
        return False
    newline = source.find('\n')
    if newline < 0:
        first, rest = source, ''
    else:
        first, rest = source[:newline], source[newline + 1:]
    if not valid_version_line(first):
        return False
    tokens = adapter_tokens(rest)
    if tokens is None:
        return False
    layout = []
    out_name = None
    pending_location = None
    default_float_precision = False
    brace = 0
    paren = 0
    i = 0
    while i < len(tokens):
        kind, text = tokens[i]
        global_scope = brace == 0 and paren == 0
        if global_scope and text == 'layout':
            if pending_location is not None:
                return False
            if (i + 5 >= len(tokens) or tokens[i + 1][1] != '('
                    or tokens[i + 2][1] != 'location' or tokens[i + 3][1] != '='
                    or tokens[i + 5][1] != ')'):
                return False
            number_kind, number_text = tokens[i + 4]
            if number_kind != 'Number' or re.fullmatch(r'\d+', number_text) is None:
                return False
            value = int(number_text)
            if value >= 16:
                return False
            pending_location = value
            i += 6
            continue
        if kind == 'Ident' and (text in ESSL3_RESERVED
                                or (text in ESSL3_KEYWORDS and text not in ESSL3_SUPPORTED_KEYWORDS)):
            return False
        if kind == 'Ident':
            if text in ('gl_FragColor', 'gl_FragData', 'gl_MaxVaryingVectors'):
                return False
            if text in REMOVED_TRANSLATE_CALLS and i + 1 < len(tokens) and tokens[i + 1][1] == '(':
                return False
        if (global_scope and text == 'precision' and i + 3 < len(tokens)
                and tokens[i + 1][1] in ('lowp', 'mediump', 'highp')
                and tokens[i + 2][1] == 'float' and tokens[i + 3][1] == ';'):
            default_float_precision = True
        if global_scope and text == 'in':
            if vertex:
                if pending_location is None:
                    return False
                location = pending_location
                pending_location = None
                j = i + 1
                if j < len(tokens) and tokens[j][1] in ('lowp', 'mediump', 'highp'):
                    j += 1
                if j >= len(tokens) or tokens[j][1] not in ('float', 'vec2', 'vec3', 'vec4'):
                    return False
                if j + 1 >= len(tokens) or tokens[j + 1][0] != 'Ident':
                    return False
                if j + 2 >= len(tokens) or tokens[j + 2][1] != ';':
                    return False
                if any(loc == location for loc, _name in layout):
                    return False
                layout.append((location, tokens[j + 1][1]))
                i += 1
                continue
            else:
                if pending_location is not None:
                    return False
                pending_location = None
                i += 1
                continue
        if global_scope and text == 'out':
            if vertex:
                if pending_location is not None:
                    return False
                pending_location = None
                i += 1
                continue
            if out_name is not None:
                return False
            if pending_location is not None:
                if pending_location != 0:
                    return False
                pending_location = None
            j = i + 1
            explicit_precision = j < len(tokens) and tokens[j][1] in ('lowp', 'mediump', 'highp')
            if explicit_precision:
                j += 1
            if j >= len(tokens) or tokens[j][1] != 'vec4':
                return False
            if j + 1 >= len(tokens) or tokens[j + 1][0] != 'Ident':
                return False
            if j + 2 >= len(tokens) or tokens[j + 2][1] != ';':
                return False
            name = tokens[j + 1][1]
            if (name in ESSL3_KEYWORDS or name in ESSL3_RESERVED
                    or name.startswith(('gl_', 'webgl_', '_webgl_')) or '__' in name):
                return False
            if not explicit_precision and not default_float_precision:
                return False
            out_name = name
            i = j + 3
            continue
        if global_scope and text in ('attribute', 'varying'):
            return False
        if pending_location is not None:
            return False
        if kind == 'Ident':
            if text == 'gl_InstanceID':
                if not vertex:
                    return False
                i += 1
                continue
            if text == 'mn_instance_id':
                return False
            if not vertex and out_name == text:
                i += 1
                continue
        if text == '{':
            brace += 1
        elif text == '}':
            brace -= 1
        elif text == '(':
            paren += 1
        elif text == ')':
            paren -= 1
        if brace < 0 or paren < 0:
            return False
        i += 1
    if brace != 0 or paren != 0 or pending_location is not None:
        return False
    if not vertex and out_name is None:
        return False
    return True


def removed_function_refusal(items) -> bool:
    return any(item[0] == 'func' and item[2] in REMOVED_FUNCTION_NAMES for item in items)


def interface_struct_refusal(items_vs, items_fs):
    def has_struct(items, varset):
        for item in items:
            if item[0] != 'decl':
                continue
            ty, quals, _decls = item[1], item[2], item[3]
            if not (quals['qual'] & varset):
                continue
            if TYPE_ALIASES.get(ty, ty).startswith('struct:'):
                return True
        return False
    return has_struct(items_vs, {'out', 'varying'}) or has_struct(items_fs, {'in', 'varying'})


def fragment_interface_refusal(items) -> bool:
    outs = []
    for item in items:
        if item[0] == 'decl' and 'out' in item[2]['qual']:
            outs.append(item)
    if len(outs) != 1:
        return True
    ty = TYPE_ALIASES.get(outs[0][1], outs[0][1])
    return ty != 'vec4'


def wire_structure_valid(fields):
    x, y, width, height = fields['read']
    if not width or not height or x + width > 16 or y + height > 16:
        return False
    if fields['topology'] > 6 or fields['index_type'] > 1 or len(fields['layouts']) > 8:
        return False
    if fields['index_count'] == 0 and fields['index_type'] != 0:
        return False
    seen = set()
    for location, size, stride, offset, _divisor in fields['layouts']:
        if location >= 16 or location in seen or size < 1 or size > 4 or offset % 4 != 0:
            return False
        if stride > 64 or (stride != 0 and (stride < 4 or stride % 4 != 0)):
            return False
        seen.add(location)
    return True


def declared_refusal(request: bytes) -> bool:
    try:
        fields = parse_wire(request)
    except (ValueError, UnicodeDecodeError):
        return True
    try:
        if not wire_structure_valid(fields):
            return True
        try:
            entries = parse_uniform_spec(fields['uniform_spec'])
        except InvalidProgram:
            return True
        for source in (fields['vs'], fields['fs']):
            if '\\\n' in source or '\\\r\n' in source:
                return True
            if outside_subset_source(source):
                return True
        if not translate_valid(fields['vs'], True) or not translate_valid(fields['fs'], False):
            return True
        if has_subnormal_inputs(fields):
            return True
        try:
            items_vs = parse_source(fields['vs'], True)
            items_fs = parse_source(fields['fs'], False)
        except (Unknown, RecursionError):
            return True
        if fragment_interface_refusal(items_fs):
            return True
        if interface_struct_refusal(items_vs, items_fs):
            return True
        if removed_function_refusal(items_vs) or removed_function_refusal(items_fs):
            return True
        try:
            if uniform_refusal(items_vs, items_fs, fields['uniform_spec'], entries):
                return True
            scan_const_program(items_vs)
            scan_const_program(items_fs)
            static_program_validate(items_vs, True)
            static_program_validate(items_fs, False)
        except (InvalidProgram, RecursionError):
            return True
        try:
            structs_vs = collect_structs(items_vs)
            structs_fs = collect_structs(items_fs)
        except (Unknown, InvalidProgram, RecursionError):
            return True
        try:
            program_vs = StageProgram(items_vs, True)
            program_fs = StageProgram(items_fs, False)
            if link_varying_refusal(items_vs, items_fs, program_fs, structs_vs, structs_fs):
                return True
            fragment_used = []
            seen_varying = set()
            for name, ty, alen, _location in find_stage_ins(items_fs, {'in', 'varying'}, structs_fs):
                if name not in program_fs.used or name in seen_varying:
                    continue
                seen_varying.add(name)
                fragment_used.append((name, ty, alen))
            uniforms, _kinds = gather_uniform_values(entries)
            run_runtime_checks(fields, items_vs, structs_vs, program_vs,
                               items_fs, structs_fs, program_fs, uniforms, fragment_used)
        except (InvalidProgram, RecursionError):
            return True
        return False
    except SeamRefusal:
        return True
