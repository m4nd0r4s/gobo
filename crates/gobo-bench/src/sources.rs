//! Benchmark programs, written once per language in the same shape.

pub const FIB_GOBO: &str =
    "fn fib(n: int) -> int {\n    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }\n}\n";
pub const FIB_LUA: &str =
    "function fib(n)\n    if n < 2 then return n else return fib(n - 1) + fib(n - 2) end\nend\n";

/// Reference `fib` in Rust.
pub fn fib_ref(n: i64) -> i64 {
    if n < 2 {
        n
    } else {
        fib_ref(n - 1) + fib_ref(n - 2)
    }
}

const SOLAR_MASS: f64 = 4.0 * std::f64::consts::PI * std::f64::consts::PI;
const DAYS: f64 = 365.24;

/// (x, y, z, vx, vy, vz, mass): the five bodies of the benchmarks-game n-body, as literals.
pub const BODIES: [[&str; 7]; 5] = [
    ["0.0", "0.0", "0.0", "0.0", "0.0", "0.0", "sm"],
    [
        "4.84143144246472090e+00",
        "-1.16032004402742839e+00",
        "-1.03622044471123109e-01",
        "1.66007664274403694e-03 * days",
        "7.69901118419740425e-03 * days",
        "-6.90460016972063023e-05 * days",
        "9.54791938424326609e-04 * sm",
    ],
    [
        "8.34336671824457987e+00",
        "4.12479856412430479e+00",
        "-4.03523417114321381e-01",
        "-2.76742510726862411e-03 * days",
        "4.99852801234917238e-03 * days",
        "2.30417297573763929e-05 * days",
        "2.85885980666130812e-04 * sm",
    ],
    [
        "1.28943695621391310e+01",
        "-1.51111514016986312e+01",
        "-2.23307578892655734e-01",
        "2.96460137564761618e-03 * days",
        "2.37847173959480950e-03 * days",
        "-2.96589568540237556e-05 * days",
        "4.36624404335156298e-05 * sm",
    ],
    [
        "1.53796971148509165e+01",
        "-2.59193146099879641e+01",
        "1.79258772950371181e-01",
        "2.68067772490389322e-03 * days",
        "1.62824170038242295e-03 * days",
        "-9.51592254519715870e-05 * days",
        "5.15138902046611451e-05 * sm",
    ],
];

#[derive(Clone, Copy, PartialEq)]
pub enum Lang {
    Gobo,
    Lua,
}

/// n-body with the five bodies as locals (`Body` structs in Gobo, tables in Lua) and the ten
/// pair interactions unrolled by this generator: the same shape in both languages.
/// `run(steps)` returns the energy after `steps` steps.
pub fn nbody_unrolled(lang: Lang) -> String {
    let g = lang == Lang::Gobo;
    let (mut s, field_names) = (String::new(), ["x", "y", "z", "vx", "vy", "vz", "mass"]);
    if g {
        s += "use math\nstruct Body { x: float, y: float, z: float, vx: float, vy: float, vz: float, mass: float }\n";
        s += "fn run(steps: int) -> float {\n";
    } else {
        s += "function run(steps)\n";
    }
    let decl = if g { "let" } else { "local" };
    let var = if g { "var" } else { "local" };
    s += &format!("    {decl} days = 365.24\n    {decl} sm = 39.47841760435743\n");
    for (i, b) in BODIES.iter().enumerate() {
        if g {
            let fields: Vec<String> = field_names
                .iter()
                .zip(b)
                .map(|(n, v)| format!("{n}: {v}"))
                .collect();
            s += &format!("    var b{i} = Body {{ {} }}\n", fields.join(", "));
        } else {
            let fields: Vec<String> = field_names
                .iter()
                .zip(b)
                .map(|(n, v)| format!("{n} = {v}"))
                .collect();
            s += &format!("    local b{i} = {{ {} }}\n", fields.join(", "));
        }
    }
    // offset the momentum so the system's total momentum is zero
    for v in ["vx", "vy", "vz"] {
        let sum: Vec<String> = (1..5).map(|i| format!("b{i}.{v} * b{i}.mass")).collect();
        s += &format!("    b0.{v} = -({}) / sm\n", sum.join(" + "));
    }
    let (open, close) = if g { ("{", "}") } else { ("do", "end") };
    s += &format!("    {var} s = 0\n");
    s += if g {
        "    while s < steps {\n"
    } else {
        "    while s < steps do\n"
    };
    for i in 0..5 {
        for j in i + 1..5 {
            s += &format!("        {open}\n");
            s += &format!(
                "            {decl} dx = b{i}.x - b{j}.x\n            {decl} dy = b{i}.y - b{j}.y\n            {decl} dz = b{i}.z - b{j}.z\n"
            );
            let sqrt = if g { "math::sqrt" } else { "math.sqrt" };
            s += &format!(
                "            {decl} d2 = dx * dx + dy * dy + dz * dz\n            {decl} mag = 0.01 / (d2 * {sqrt}(d2))\n"
            );
            for (v, d) in [("vx", "dx"), ("vy", "dy"), ("vz", "dz")] {
                if g {
                    s += &format!("            b{i}.{v} -= {d} * b{j}.mass * mag\n");
                } else {
                    s += &format!("            b{i}.{v} = b{i}.{v} - {d} * b{j}.mass * mag\n");
                }
            }
            for (v, d) in [("vx", "dx"), ("vy", "dy"), ("vz", "dz")] {
                if g {
                    s += &format!("            b{j}.{v} += {d} * b{i}.mass * mag\n");
                } else {
                    s += &format!("            b{j}.{v} = b{j}.{v} + {d} * b{i}.mass * mag\n");
                }
            }
            s += &format!("        {close}\n");
        }
    }
    for i in 0..5 {
        for (p, v) in [("x", "vx"), ("y", "vy"), ("z", "vz")] {
            if g {
                s += &format!("        b{i}.{p} += 0.01 * b{i}.{v}\n");
            } else {
                s += &format!("        b{i}.{p} = b{i}.{p} + 0.01 * b{i}.{v}\n");
            }
        }
    }
    s += if g {
        "        s += 1\n    }\n"
    } else {
        "        s = s + 1\n    end\n"
    };
    // energy
    s += &format!("    {var} e = 0.0\n");
    let upd = |expr: String| {
        if g {
            format!("    e += {expr}\n")
        } else {
            format!("    e = e + {expr}\n")
        }
    };
    for i in 0..5 {
        s += &upd(format!(
            "0.5 * b{i}.mass * (b{i}.vx * b{i}.vx + b{i}.vy * b{i}.vy + b{i}.vz * b{i}.vz)"
        ));
        for j in i + 1..5 {
            let sqrt = if g { "math::sqrt" } else { "math.sqrt" };
            s += &format!(
                "    {{ let dx = b{i}.x - b{j}.x\n    let dy = b{i}.y - b{j}.y\n    let dz = b{i}.z - b{j}.z\n    e -= b{i}.mass * b{j}.mass / {sqrt}(dx * dx + dy * dy + dz * dz) }}\n"
            );
        }
    }
    if !g {
        // the Gobo-style blocks above use `let`/`{}`; rewrite them for Lua
        s = s
            .replace("{ let dx", "do local dx")
            .replace("    let dy", "    local dy")
            .replace("    let dz", "    local dz")
            .replace("e -= ", "e = e - ")
            .replace(") }\n", ") end\n");
    }
    s += "    e\n";
    s += if g { "}\n" } else { "end\n" };
    // Gobo needs `e` as the tail expression; Lua needs `return e`
    if !g {
        s = s.replacen("    e\nend\n", "    return e\nend\n", 1);
    }
    s
}

/// n-body with lists/arrays and loops (the idiomatic shape): the same code in both languages.
pub fn nbody_arrays(lang: Lang) -> String {
    let g = lang == Lang::Gobo;
    let mut cols: Vec<Vec<String>> = vec![vec![]; 7];
    for b in BODIES.iter() {
        for (k, v) in b.iter().enumerate() {
            cols[k].push(v.to_string());
        }
    }
    let names = ["x", "y", "z", "vx", "vy", "vz", "m"];
    let mut s = String::new();
    if g {
        s += "use math\nfn run(steps: int) -> float {\n    let days = 365.24\n    let sm = 39.47841760435743\n";
    } else {
        s += "function run(steps)\n    local days = 365.24\n    local sm = 39.47841760435743\n";
    }
    for (n, c) in names.iter().zip(&cols) {
        if g {
            s += &format!("    var {n} = [{}]\n", c.join(", "));
        } else {
            // Lua arrays are 1-based; index 0 is shifted below
            s += &format!("    local {n} = {{ {} }}\n", c.join(", "));
        }
    }
    let ix = |i: &str| if g { i.to_string() } else { format!("{i} + 1") };
    for v in ["vx", "vy", "vz"] {
        let sum: Vec<String> = (1..5)
            .map(|i| format!("{v}[{}] * m[{}]", ix(&i.to_string()), ix(&i.to_string())))
            .collect();
        if g {
            s += &format!("    {v}[0] = -({}) / sm\n", sum.join(" + "));
        } else {
            s += &format!("    {v}[1] = -({}) / sm\n", sum.join(" + "));
        }
    }
    let sqrt = if g { "math::sqrt" } else { "math.sqrt" };
    if g {
        s += "    var s = 0\n    while s < steps {\n        var i = 0\n        while i < 5 {\n            var j = i + 1\n            while j < 5 {\n";
    } else {
        s += "    local s = 0\n    while s < steps do\n        local i = 0\n        while i < 5 do\n            local j = i + 1\n            while j < 5 do\n";
    }
    let (li, lj) = (ix("i"), ix("j"));
    let l = if g { "let" } else { "local" };
    s += &format!(
        "                {l} dx = x[{li}] - x[{lj}]\n                {l} dy = y[{li}] - y[{lj}]\n                {l} dz = z[{li}] - z[{lj}]\n"
    );
    s += &format!(
        "                {l} d2 = dx * dx + dy * dy + dz * dz\n                {l} mag = 0.01 / (d2 * {sqrt}(d2))\n"
    );
    for (v, d) in [("vx", "dx"), ("vy", "dy"), ("vz", "dz")] {
        s += &format!("                {v}[{li}] = {v}[{li}] - {d} * m[{lj}] * mag\n");
        s += &format!("                {v}[{lj}] = {v}[{lj}] + {d} * m[{li}] * mag\n");
    }
    if g {
        s += "                j += 1\n            }\n            i += 1\n        }\n        i = 0\n        while i < 5 {\n";
    } else {
        s += "                j = j + 1\n            end\n            i = i + 1\n        end\n        i = 0\n        while i < 5 do\n";
    }
    for (p, v) in [("x", "vx"), ("y", "vy"), ("z", "vz")] {
        s += &format!("            {p}[{li}] = {p}[{li}] + 0.01 * {v}[{li}]\n");
    }
    if g {
        s += "            i += 1\n        }\n        s += 1\n    }\n    var e = 0.0\n    var i = 0\n    while i < 5 {\n";
    } else {
        s += "            i = i + 1\n        end\n        s = s + 1\n    end\n    local e = 0.0\n    local i = 0\n    while i < 5 do\n";
    }
    s += &format!(
        "        e = e + 0.5 * m[{li}] * (vx[{li}] * vx[{li}] + vy[{li}] * vy[{li}] + vz[{li}] * vz[{li}])\n"
    );
    if g {
        s += "        var j = i + 1\n        while j < 5 {\n";
    } else {
        s += "        local j = i + 1\n        while j < 5 do\n";
    }
    s += &format!(
        "            {l} dx = x[{li}] - x[{lj}]\n            {l} dy = y[{li}] - y[{lj}]\n            {l} dz = z[{li}] - z[{lj}]\n"
    );
    s += &format!("            e = e - m[{li}] * m[{lj}] / {sqrt}(dx * dx + dy * dy + dz * dz)\n");
    if g {
        s += "            j += 1\n        }\n        i += 1\n    }\n    e\n}\n";
    } else {
        s += "            j = j + 1\n        end\n        i = i + 1\n    end\n    return e\nend\n";
    }
    s
}

/// The same n-body in Rust (f64, same operation order), to check the energies.
pub fn nbody_ref(steps: i64) -> f64 {
    let sm = SOLAR_MASS;
    let parse = |s: &str| -> f64 {
        let (num, rest) = match s.split_once(" * ") {
            Some((n, r)) => (n, Some(r)),
            None => (s, None),
        };
        let n: f64 = if num == "sm" {
            sm
        } else {
            num.parse().unwrap()
        };
        match rest {
            Some("days") => n * DAYS,
            Some("sm") => n * sm,
            _ => n,
        }
    };
    let mut b: Vec<[f64; 7]> = BODIES
        .iter()
        .map(|r| core::array::from_fn(|k| parse(r[k])))
        .collect();
    for v in 3..6 {
        let p: f64 = (1..5).map(|i| b[i][v] * b[i][6]).sum();
        b[0][v] = -p / sm;
    }
    for _ in 0..steps {
        for i in 0..5 {
            for j in i + 1..5 {
                let (dx, dy, dz) = (b[i][0] - b[j][0], b[i][1] - b[j][1], b[i][2] - b[j][2]);
                let d2 = dx * dx + dy * dy + dz * dz;
                let mag = 0.01 / (d2 * d2.sqrt());
                let (mi, mj) = (b[i][6], b[j][6]);
                b[i][3] -= dx * mj * mag;
                b[i][4] -= dy * mj * mag;
                b[i][5] -= dz * mj * mag;
                b[j][3] += dx * mi * mag;
                b[j][4] += dy * mi * mag;
                b[j][5] += dz * mi * mag;
            }
        }
        for body in b.iter_mut() {
            for k in 0..3 {
                body[k] += 0.01 * body[3 + k];
            }
        }
    }
    let mut e = 0.0;
    for i in 0..5 {
        e += 0.5 * b[i][6] * (b[i][3] * b[i][3] + b[i][4] * b[i][4] + b[i][5] * b[i][5]);
        for j in i + 1..5 {
            let (dx, dy, dz) = (b[i][0] - b[j][0], b[i][1] - b[j][1], b[i][2] - b[j][2]);
            e -= b[i][6] * b[j][6] / (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    e
}
