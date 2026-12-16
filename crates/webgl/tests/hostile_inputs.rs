use std::time::{Duration, Instant};
use webgl::{Context, Primitive, Program, Texture};

const FS: &str = "precision mediump float;void main(){gl_FragColor=vec4(1.);}";

struct Timings {
    cases: usize,
    diag: Duration,
    link: Duration,
    draw: Duration,
}

impl Timings {
    fn new() -> Self {
        Self { cases: 0, diag: Duration::ZERO, link: Duration::ZERO, draw: Duration::ZERO }
    }

    fn compile(&mut self, label: &str, vs: &str, fs: &str) {
        let start = Instant::now();
        let d = Program::diagnostics(vs, fs);
        let diag = start.elapsed();
        assert!(diag < Duration::from_secs(1), "{label} diagnostics took {diag:?}");
        assert!(d.iter().all(|(_, log)| log.len() <= 65_536), "{label} log exceeded cap");
        let start = Instant::now();
        let _ = Program::link(vs, fs);
        let link = start.elapsed();
        assert!(link < Duration::from_secs(1), "{label} link took {link:?}");
        self.cases += 1;
        self.diag = self.diag.max(diag);
        self.link = self.link.max(link);
    }

    fn draw(&mut self, label: &str, vs: &str, fs: &str) {
        self.draw_expect(label, vs, fs, None);
    }

    fn draw_ok(&mut self, label: &str, vs: &str, fs: &str, pixel: [u8; 4]) {
        self.draw_expect(label, vs, fs, Some(pixel));
    }

    fn draw_expect(&mut self, label: &str, vs: &str, fs: &str, pixel: Option<[u8; 4]>) {
        let mut program = Program::link(vs, fs).unwrap_or_else(|| panic!("{label} failed to link"));
        program.bind_attrib_location(0, "position").unwrap();
        let mut context = Context::new(Texture::rgba8(1, 1, &[0, 0, 0, 255]).unwrap());
        context.use_program(program);
        let quad = [
            ([-1., -1., 0., 1.], [0., 0., 0., 1.]),
            ([1., -1., 0., 1.], [1., 0., 0., 1.]),
            ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
            ([1., 1., 0., 1.], [1., 1., 0., 1.]),
            ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
            ([1., -1., 0., 1.], [1., 0., 0., 1.]),
        ];
        let attributes: Vec<[(usize, &[f32]); 2]> = quad
            .iter()
            .map(|(clip, uv)| [(0, &clip[..]), (1, &uv[..])])
            .collect();
        let vertices: Vec<&[(usize, &[f32])]> = attributes.iter().map(|vertex| &vertex[..]).collect();
        let start = Instant::now();
        let result = context.draw_primitives_by_location(Primitive::Triangles, &vertices);
        match pixel {
            None => assert!(result.is_none(), "{label} draw unexpectedly succeeded"),
            Some(pixel) => {
                assert!(result.is_some(), "{label} draw unexpectedly failed");
                assert_eq!(context.read_pixels([0, 0, 1, 1]).unwrap(), pixel, "{label} pixel");
            }
        }
        let draw = start.elapsed();
        assert!(draw < Duration::from_secs(1), "{label} draw took {draw:?}");
        self.cases += 1;
        self.draw = self.draw.max(draw);
    }
}

#[test]
fn hostile_inputs_finish_within_budget() {
    let mut t = Timings::new();
    let mut a = String::from("#define A0\n");
    for i in 1..=10 {
        let p = format!("A{}", i - 1);
        a.push_str(&format!("#define A{i} {p} {p} {p} {p} {p} {p} {p} {p} {p} {p}\n"));
    }
    t.compile("body", &format!("{a}A10\nvoid main(){{gl_Position=vec4(1.);}}"), FS);
    let mut many = a.clone();
    for _ in 0..600 {
        many.push_str("#if A6 1\n#endif\n");
    }
    many.push_str("void main(){gl_Position=vec4(1.);}");
    t.compile("many_if", &many, FS);
    t.compile("if_elif", &format!("{a}#if 0\n#elif A10 1\n#endif\nvoid main(){{gl_Position=vec4(1.);}}"), FS);
    t.compile("ifdef_chain", &format!("{a}#if defined(A10) && A9 1\n#endif\nvoid main(){{gl_Position=vec4(1.);}}"), FS);
    let mut f = String::from("#define F(x) x x x x x x x x x x\n#define E\n");
    f.push_str("F(F(F(F(F(F(F(F(E))))))))\nvoid main(){gl_Position=vec4(1.);}");
    t.compile("fn_macro", &f, FS);
    let mut f2 = String::from("#define F(x) x x x x x x x x x x\n#define G(x) F(F(F(F(F(F(F(x)))))))\n");
    f2.push_str("#if G(1)\n#endif\nvoid main(){gl_Position=vec4(1.);}");
    t.compile("fn_macro_if", &f2, FS);
    let mut d = String::from("#define E0 $\n");
    for i in 1..=8 {
        let p = format!("E{}", i - 1);
        d.push_str(&format!("#define E{i} {p} {p} {p} {p} {p}\n"));
    }
    d.push_str("E8\nvoid main(){gl_Position=vec4(1.);}");
    t.compile("diag", &d, FS);
    t.compile(
        "diag_fs",
        "void main(){gl_Position=vec4(1.);}",
        &d.replace("void main(){gl_Position=vec4(1.);}", "void main(){gl_FragColor=vec4(1.);}"),
    );
    let many_err = "$ ".repeat(8000);
    t.compile("many_err", &many_err, FS);
    let mut undecl = String::from("void main(){");
    for _ in 0..3000 {
        undecl.push_str("x=1.;");
    }
    undecl.push('}');
    t.compile("undeclared", &undecl, FS);

    for w in [200usize, 1000] {
        let mut s = String::from("struct S0{float a;};\n");
        for lvl in 1..=4 {
            s.push_str(&format!("struct S{lvl}{{"));
            for k in 0..w {
                s.push_str(&format!("S{} f{k};", lvl - 1));
            }
            s.push_str("};\n");
        }
        let vs = format!("{s}uniform S4 u;void main(){{gl_Position=vec4(u.f0.f0.f0.f0.a);}}");
        let fs = format!("precision highp float;{s}uniform S4 u;void main(){{gl_FragColor=vec4(u.f0.f0.f0.f0.a);}}");
        t.compile(&format!("wide{w}"), &vs, &fs);
        let vs2 = format!("{s}void main(){{S4 a;S4 b;gl_Position=vec4(a==b?1.:0.);}}");
        t.compile(&format!("wide_eq{w}"), &vs2, FS);
        let vs3 = format!("{s}void main(){{S4 a;S4 b[4];b[1]=a;gl_Position=vec4(b[1].f1.f1.f1.f1.a);}}");
        t.compile(&format!("wide_arr{w}"), &vs3, FS);
    }
    for depth in [10usize, 40, 200] {
        let mut s = String::from("struct S0{float x;};\n");
        for lvl in 1..=depth {
            s.push_str(&format!("struct S{lvl}{{S{} a;S{} b;}};\n", lvl - 1, lvl - 1));
        }
        t.compile(&format!("deep{depth}"), &format!("{s}void main(){{S{depth} s;gl_Position=vec4(1.);}}"), FS);
        let mut s = String::from("struct S0{float x;};\n");
        for lvl in 1..=4 {
            s.push_str(&format!(
                "struct S{lvl}{{S{} a;S{} b;S{} c;S{} d;S{} e;S{} f;S{} g;S{} h;}};\n",
                lvl - 1, lvl - 1, lvl - 1, lvl - 1, lvl - 1, lvl - 1, lvl - 1, lvl - 1
            ));
        }
        t.compile("deep_ok", &format!("{s}void main(){{S4 s;S4 t;gl_Position=vec4(s==t?1.:0.);}}"), FS);
    }
    for src in [
        "struct S{mat4 a[1000000];};uniform S u[1000000];void main(){u[999999].a[0];gl_Position=vec4(1.);}",
        "struct S{mat4 a[1000000];};void main(){S s[1000000];s[999999].a[0]=mat4(1.);gl_Position=vec4(1.);}",
        "struct S{float a[100000];};void main(){S s;S t;t=s;gl_Position=vec4(t.a[3]);}",
        "struct S{float a[2147483647];};struct T{S a;S b;};void main(){T t;gl_Position=vec4(t.b.a[3]);}",
        "struct S{float a[46341];};struct T{S a[46341];};void main(){T t;gl_Position=vec4(t.a[2].a[3]);}",
        "struct S{float a[46341];};struct T{S a[46341];};void main(){T t[4];gl_Position=vec4(t[2].a[2].a[3]);}",
        "struct S{float a[3];};struct T{S a[3];};struct U{T a[3];};void main(){U u;int i=1;u.a[i].a[i].a[i]=1.;gl_Position=vec4(u.a[i].a[1].a[i]);}",
        "uniform vec4 u[2147483647];void main(){gl_Position=u[2147483646];}",
        "void main(){float a[2147483647];gl_Position=vec4(a[2147483646]);}",
        "void main(){mat4 a[1000000];a[999999][3][3]=1.;gl_Position=vec4(a[999999][3][3]);}",
        "void main(){mat4 a[1000];int i=2;a[i][i][i]=1.;gl_Position=vec4(a[i][i][i]);}",
    ] {
        t.compile(&src[..src.len().min(60)], src, FS);
    }

    let vs = "attribute vec4 position;void main(){gl_Position=position;}";
    t.draw(
        "triple_loop",
        vs,
        "precision highp float;void main(){float s=0.;for(int i=0;i<256;i++)for(int j=0;j<256;j++)for(int k=0;k<256;k++)s+=.0001;gl_FragColor=vec4(s,0.,0.,1.);}",
    );
    t.draw_ok(
        "bulk_copy",
        vs,
        "precision highp float;
            struct A{mat4 a,b,c,d;};
            struct B{A a,b,c,d;};
            struct C{B a,b,c,d;};
            struct D{C a,b,c,d;};
            void main(){D x;D y;for(int i=0;i<100;i++){y=x;}gl_FragColor=y.a.a.a.a[0];}",
        [0, 0, 0, 0],
    );
    let fields: String = (0..1000).map(|i| format!("vec4 f{i};")).collect();
    let wide_fs = format!(
        "precision highp float;struct S{{{fields}}};
         void main(){{S a;S b;float s=0.;
         for(int i=0;i<256;i++)for(int j=0;j<256;j++){{if(a==b)s+=1.;}}
         gl_FragColor=vec4(s);}}"
    );
    t.draw("wide_eq_loop", vs, &wide_fs);

    let mut deep = String::from("precision highp float;");
    for i in 0..11 {
        deep.push_str(&format!("void f{i}(){{"));
        deep.push_str(&"if(true){".repeat(100));
        if i > 0 {
            deep.push_str(&format!("f{}();", i - 1));
        }
        deep.push_str(&"}".repeat(100));
        deep.push('}');
    }
    deep.push_str("void main(){f10();gl_FragColor=vec4(1.);}");
    let mut program = Program::link(vs, &deep).unwrap();
    program.bind_attrib_location(0, "position").unwrap();
    let mut context = Context::new(Texture::rgba8(1, 1, &[0, 0, 0, 255]).unwrap());
    context.use_program(program);
    let start = Instant::now();
    assert!(context.draw_primitives_by_location(
        Primitive::Triangles,
        &[
            &[(0, &[-1., -1., 0., 1.][..])],
            &[(0, &[1., -1., 0., 1.][..])],
            &[(0, &[-1., 1., 0., 1.][..])],
        ],
    ).is_none());
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(1), "deep call chain took {elapsed:?}");
    t.cases += 1;
    t.draw = t.draw.max(elapsed);

    eprintln!(
        "hostile inputs: cases={} max_diag={:?} max_link={:?} max_draw={:?}",
        t.cases, t.diag, t.link, t.draw
    );
}

#[test]
fn exhausted_draw_preserves_framebuffer() {
    let vs = "attribute vec4 position;void main(){gl_Position=position;}";
    let fs = "precision highp float;void main(){float s=0.;for(int i=0;i<128;i++)for(int j=0;j<128;j++)for(int k=0;k<80;k++)s+=1.;gl_FragColor=vec4(1.,0.,0.,1.);}";
    let mut program = Program::link(vs, fs).unwrap();
    program.bind_attrib_location(0, "position").unwrap();
    let mut context = Context::new(Texture::rgba8(1, 1, &[255; 4]).unwrap());
    context.use_program(program);
    context.clear([11, 22, 33, 44]);
    let before = context.read_pixels([0, 0, 16, 16]).unwrap();
    let quad = [
        [-1., -1., 0., 1.],
        [1., -1., 0., 1.],
        [-1., 1., 0., 1.],
        [1., 1., 0., 1.],
        [-1., 1., 0., 1.],
        [1., -1., 0., 1.],
    ];
    let vertices: Vec<[(usize, &[f32]); 1]> = quad.iter().map(|clip| [(0, &clip[..])]).collect();
    let inputs: Vec<&[(usize, &[f32])]> = vertices.iter().map(|v| &v[..]).collect();
    let start = Instant::now();
    assert!(context.draw_primitives_by_location(Primitive::Triangles, &inputs).is_none());
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(1), "exhausted draw took {elapsed:?}");
    assert_eq!(context.read_pixels([0, 0, 16, 16]).unwrap(), before);
}
