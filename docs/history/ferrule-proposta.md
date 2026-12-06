# Ferrule: proposta de linguagem de script embarcável para Rust

> *Ferrule*: o anel de metal que une duas peças, como a virola de um lápis. A ideia é essa: unir o host Rust ao código de script sem fricção.
> Extensão: `.fe` · Crate: `ferrule` · Estado: proposta de design (v0.1, dezembro de 2026)

---

## 0. Resumo executivo

Ferrule é uma linguagem **estaticamente tipada com inferência local**, com **semântica de valor (copy-on-write)**, **contagem de referências sem GC de tracing**, executada numa **VM de registradores *stackless***. Foi desenhada desde o início para ser embarcada em aplicações Rust: game engines, sistemas de plugins, regras de negócio, configuração programável.

Os seis pilares, por ordem de prioridade:

1. **Interop com Rust de primeira classe.** `#[derive(Script)]` e `#[ferrule::module]`. Assinaturas verificadas *no carregamento*, não na chamada. Sem `Box<dyn Any>` espalhado pelo código do host.
2. **Previsibilidade.** Sem pausas de GC. Custos de memória determinísticos. Modo de execução determinístico bit a bit, para netcode, replays e simulação.
3. **Segurança e sandboxing por capacidades.** O script só vê o que o host lhe dá. Combustível (*fuel*), limite de memória e limite de profundidade. Erros do script nunca dão `panic` no host.
4. **Corrotinas e estado serializável.** O `wait(2.0)` num script de cutscene é nativo. O estado da VM pode ser salvo e restaurado (save games, rollback).
5. **Hot reload com preservação de estado.** Feito para iteração rápida em jogos e plugins.
6. **Ferramentas desde o dia 1.** LSP, formatador, REPL e depurador (DAP). A tipagem estática viabiliza autocompletar das APIs do host.

O espaço que Ferrule ocupa: **Rhai e Rune** são dinâmicas, ergonômicas e lentas, com erros só em runtime. **Roto** é estática e rápida (JIT), mas tem escopo mais estreito e não tem corrotinas. **Luau/mlua** são maduras e rápidas, mas trazem dependência C e uma fronteira de tipos que o Rust não enxerga. Ferrule mira o meio: *a ergonomia de um script, o contrato de tipos de Rust, a previsibilidade que um jogo exige*.

---

## 1. Pesquisa: o que já existe e o que aprender

| | Tipagem | Execução | Interop Rust | Corrotinas | Limites / sandbox | Hot reload | Observação |
|---|---|---|---|---|---|---|---|
| **Rhai** | dinâmica | interpretador de AST | muito simples (`register_fn`) | não nativas | max operações, profundidade, tamanho | recompila AST | ótima ergonomia, desempenho modesto |
| **Rune** | dinâmica | VM de pilha | boa, macros | sim (async/generators) | parcial | sim | sintaxe tipo Rust, mais "pesada" |
| **Roto** (NLnet Labs) | **estática** | **JIT Cranelift** | tipos precisam ser `Clone`/`Copy` | não | escopo restrito | sim | nasceu para roteamento BGP (Rotonda), hoje de propósito geral |
| **mlua + Lua/LuaJIT/Luau** | dinâmica (Luau: gradual) | VM C / JIT | via FFI, `UserData` | sim | memória e interrupções; Luau tem sandbox | manual | maduro, mas com dependência C e GC próprio |
| **Piccolo** | dinâmica (Lua) | VM *stackless* em Rust puro | `gc-arena` | sim, e preemptivas | fuel nativo | — | experimental, conceitos excelentes |
| **Steel** | dinâmica (Scheme) | VM | boa | sim | — | — | cogitado para o Helix |
| **Wasm (wasmtime)** | depende da linguagem fonte | AOT/JIT | ABI / Component Model | não nativas (há async) | **o melhor**: fuel, memória, isolamento | módulo inteiro | exige toolchain externa; fricção para "scripts" |

### Lições incorporadas

- **De Luau:** tipagem ajuda em bases de código grandes, e esse foi o motivo original da Roblox. Sandboxing e otimização brigam entre si: se o ambiente global é mutável via metatables, o compilador não consegue otimizar acessos. → **Em Ferrule não existe ambiente global mutável.** Os módulos são resolvidos estaticamente.
- **De Luau (codegen nativo):** o JIT dá ganhos típicos de 1,5–2,5× em código computacional. É útil, mas **não pode ser obrigatório**, porque iOS e consoles proíbem JIT. → O interpretador é o caminho principal e o JIT é um *tier* opcional.
- **De Roto:** tipagem estática mais Cranelift funciona bem em Rust. Mas exigir `Clone` em todo tipo do host é limitante. → Ferrule distingue **tipos-valor** (copiados) de **handles** (opacos, sem `Clone`).
- **De Piccolo:** VM *stackless* (sem recursão na pilha do Rust) permite fuel preciso, corrotinas que *yield* através de chamadas ao host e serialização do estado. → Adotado.
- **De Rhai:** a experiência de registrar funções do host precisa ser trivial, e os limites (operações, profundidade, tamanho de string) são uma funcionalidade de primeira classe. → Adotado.
- **De Swift:** semântica de valor com copy-on-write elimina a maioria dos ciclos e quase todos os bugs de aliasing, sem GC. → É o modelo de memória central.
- **De Koka (Perceus):** quando o refcount é 1, a mutação acontece *in place*, sem cópia. → É o que torna o COW barato.
- **De wasm:** o isolamento por capacidades (nada é ambiente, tudo é importado) é o modelo certo para plugins de terceiros.

---

## 2. Não-objetivos (tão importantes quanto os objetivos)

- **Não** substituir Rust. Não há lifetimes, borrow checker nem `unsafe`.
- **Não** ter metaprogramação pesada, macros ou reflexão arbitrária em v1.
- **Não** ter threads dentro de um script. Paralelismo = várias VMs isoladas.
- **Não** ser uma linguagem standalone com ecossistema de pacotes próprio em v1. O host é o "ecossistema".
- **Não** competir com LuaJIT em pico de desempenho. O alvo é "rápido o suficiente e previsível".

---

## 3. A linguagem

### 3.1 Um primeiro olhar

```rust
// enemy.fe: comportamento de um inimigo
use game::{Entity, Vec3, spawn, play_sound}
use game::time::wait

struct Config {
    speed: float = 4.0,          // campos com valor padrão
    aggro_radius: float = 12.0,
}

enum Mood {
    Idle,
    Chasing(target: Entity),
    Fleeing { from: Vec3, until: float },
}

state {                          // sobrevive a hot reload
    var kills: int = 0
}

pub fn on_update(self: Entity, dt: float, cfg: Config) {
    let target = self.nearest_player()?          // `?` em Option: sai cedo se None
    let dist = (target.pos - self.pos).length()

    if dist < cfg.aggro_radius {
        self.move_towards(target.pos, cfg.speed * dt)
    }
}

pub fn on_death(self: Entity) {
    kills += 1
    play_sound("death_{self.kind}", at: self.pos)  // interpolação + argumento nomeado
    for i in 0..3 {
        spawn("coin", at: self.pos + Vec3(0, i as float * 0.5, 0))
    }
}

// corrotina: suspende e é retomada pelo host nos frames seguintes
pub fn intro(boss: Entity) {
    boss.play_anim("roar")
    wait(1.5)
    boss.set_invulnerable(false)
}
```

### 3.2 Princípios de sintaxe

- **Cara de Rust, sem a cerimônia.** Quem escreve o host em Rust lê scripts sem esforço. Mantêm-se `fn`, `struct`, `enum`, `match`, `impl`, `use`, `pub`, `?`, closures `|x| x + 1`.
- **Sem `;` obrigatório.** As instruções terminam em quebra de linha, com regras de continuação ao estilo Go/Swift: a linha continua se termina em operador binário, `(`, `[` ou `,`.
- **Sem `mut`.** Usa-se `let` (imutável) e `var` (mutável).
- **Tudo é expressão:** `if`, `match` e blocos.
- **Argumentos nomeados e padrões** (`spawn("coin", at: pos)`), essenciais para APIs de jogo legíveis.
- **Interpolação de strings:** `"hp: {self.hp}"`.
- **Atributos** com `@`: `@export`, `@on("damage")`, `@deterministic`, `@migrate`.

### 3.3 Sistema de tipos

**Estático, com inferência local bidirecional.** As assinaturas de funções `pub` exigem anotação, e o resto é inferido. É a mesma regra do Rust, e pelos mesmos motivos: verificação modular, mensagens de erro locais, hot reload de um módulo sem rechecar o mundo e APIs estáveis para o host.

| Categoria | Tipos |
|---|---|
| Primitivos | `bool`, `int` (i64), `float` (f64), `f32`, `char`, `string` |
| Vetores (valor, f32) | `Vec2`, `Vec3`, `Vec4`, `Quat`, `Color` (fornecidos pela stdlib "math", opcional) |
| Compostos | tuplas `(int, string)`, listas `[T]`, mapas `Map<K, V>`, conjuntos `Set<T>` |
| Opcionais | `T?` (açúcar para `Option<T>`), `Result<T, E>` |
| Usuário | `struct` (valor), `enum` (soma com payloads), `class` (referência) |
| Funções | `fn(int, float) -> bool`, closures |
| Host | tipos-valor do host (`#[script(value)]`) e handles opacos (`#[script(handle)]`) |
| Escape hatch | `any`, com downcast `x as? Config` (para dados vindos de JSON/config) |

**Genéricos:** funções e structs genéricas (`fn first<T>(xs: [T]) -> T?`). Como a representação de valores na VM é uniforme, não é preciso monomorfizar: há uma versão de bytecode por função.

**Traits leves (`trait`):** só métodos, sem tipos associados em v1. Despacho estático quando o tipo é conhecido, `dyn Trait` quando não é. É o mecanismo para **contratos de plugin**:

```rust
// definido pelo host (gerado a partir de Rust; ver §5.4)
trait Plugin {
    fn name() -> string
    fn on_load(ctx: PluginCtx) -> Result<(), string>
    fn on_command(ctx: PluginCtx, cmd: string, args: [string]) -> bool
}

// escrito pelo autor do plugin
@export
struct MyPlugin {}

impl Plugin for MyPlugin {
    fn name() -> string { "hello" }
    fn on_load(ctx: PluginCtx) -> Result<(), string> {
        ctx.log("carregado!")
        Ok(())
    }
    fn on_command(ctx: PluginCtx, cmd: string, args: [string]) -> bool {
        match cmd {
            "hi" => { ctx.reply("olá, {args.get(0) ?? "mundo"}"); true }
            _ => false,
        }
    }
}
```

**Números:**
- Overflow de `int` é **erro de runtime (trap)**, nunca comportamento silencioso. Quem quer wrapping chama `wrapping_add` explicitamente.
- Divisão inteira por zero também gera trap.
- Não há conversões implícitas entre `int` e `float`. Literais são polimórficos: `Vec3(0, 1, 0)` aceita inteiros literais onde se espera `f32`.

### 3.4 Modelo de memória: valor por padrão, referência quando se pede

Esta é a decisão central da linguagem.

```rust
var a = [1, 2, 3]
var b = a          // cópia lógica (O(1): só incrementa o refcount)
b.push(4)          // COW: copia só se refcount > 1. Aqui copia.
// a == [1, 2, 3], b == [1, 2, 3, 4]

var c = [1, 2, 3]
c.push(4)          // refcount == 1 → muta in place, zero cópias
```

- **`struct`, `enum`, listas, mapas e strings têm semântica de valor.** Atribuir ou passar como argumento é uma cópia lógica, implementada com COW mais *reuse in place* quando o refcount é 1 (Perceus).
- **`class` tem semântica de referência**: identidade compartilhada e mutação visível por todos os aliases. É a única forma de criar grafos e ciclos.
- **`weak T`** cria referências fracas para quebrar ciclos (pai ↔ filho).
- **Não há GC de tracing.** Tudo é RC não atômico, porque cada VM é *single-threaded*. Em modo debug, um **detector de ciclos** opcional roda sob demanda (`engine.collect_cycles()`), por exemplo no fim de cada frame em builds de dev, e **avisa** sobre vazamentos em vez de coletar silenciosamente. Em release ele pode ficar ligado como coletor de backup incremental.

**Por que não usar GC de tracing?**
1. Pausas imprevisíveis são o inimigo número um em jogos.
2. RC mapeia trivialmente para `Rc`/`Arc` do Rust, o que facilita o interop.
3. A destruição é determinística: o `drop` de um handle do host acontece *exatamente* quando o último script solta a referência, o que importa para recursos (texturas, sockets).
4. Com semântica de valor como padrão, ciclos são raros e explícitos (só com `class`).

**Custo:** incrementos e decrementos de RC. Mitigação: o compilador elide pares inc/dec (análise de borrow simples para parâmetros não escapados, à la Perceus/Lobster), e os tipos-valor pequenos (`int`, `float`, `Vec3`) não são alocados no heap.

### 3.5 Erros

Há dois mundos distintos:

1. **Erros esperados** usam `Result<T, E>` e `T?`, com `?` para propagar e `??` para valor padrão.
2. **Traps** cobrem bugs e limites: overflow, índice fora do intervalo, `unwrap` em `None`, fuel esgotado, memória excedida e `panic("...")` explícito. Um trap **desenrola a chamada do script inteira** e retorna `Err(ScriptError)` ao host, com backtrace e spans de código-fonte. **Nunca há `panic` no host.**

```rust
fn parse_level(src: string) -> Result<Level, string> {
    let header = src.lines().first() ?? return Err("arquivo vazio")
    let version = header.strip_prefix("v")?.parse_int()?   // ? converte Option→Result com erro genérico
    ...
}
```

### 3.6 Corrotinas e tempo

Como a VM é *stackless*, qualquer função pode suspender, inclusive no meio de uma chamada a uma função do host que pede suspensão:

```rust
pub fn dialogue(npc: Entity, player: Entity) {
    npc.say("Olá, viajante.")
    wait_until(|| player.pressed("confirm"))
    let choice = ui::choose(["Comprar", "Sair"])    // host suspende até o jogador escolher
    match choice {
        0 => shop::open(npc),
        _ => npc.say("Até mais."),
    }
}
```

- `yield` e `wait` são funções do host (ou da stdlib `time`), não palavras-chave mágicas. Uma função do host pode retornar `Suspend(token)`.
- Não há `async`/`await` com coloração de funções. Qualquer função pode suspender (*effect-free coroutines*, como em Lua). O custo dessa escolha é que o host precisa saber que uma chamada pode retornar `Yielded`, e a API do host deixa isso explícito (§5.3).
- **Integração com `async` do Rust:** uma `Task` de script implementa `Future` (feature `async`), de modo que um host Tokio pode fazer `task.await`.

### 3.7 Módulos e visibilidade

- Cada arquivo é um módulo. `use` resolve **estaticamente**: módulos do host (`game::...`), módulos do próprio pacote (`self::util`) e a stdlib.
- **Não existe namespace global mutável.** As variáveis de módulo vivem no bloco `state { }` (§6), são explícitas e serializáveis.
- `pub` controla o que o host enxerga. `@export` marca entry points de plugin.

### 3.8 Stdlib (deliberadamente pequena e modular)

| Módulo | Conteúdo | Habilitado por padrão |
|---|---|---|
| `core` | Option, Result, iteradores, strings, listas, mapas, conversões | sempre |
| `math` | Vec2/3/4, Quat, Color, funções trig **com `libm` determinística** | sim |
| `time` | `wait`, `wait_until`, `now` (fornecido pelo host) | opt-in |
| `rand` | PRNG com seed explícita (sem entropia global) | opt-in |
| `json` | parse/serialize para `any` e structs | opt-in |
| `log` | `debug`, `info`, `warn`, roteados para `tracing` no host | sim |

Não há `fs`, `net` nem `process`. Se o host quiser expô-los, ele escreve o módulo, e assim decide a política.

---

## 4. Arquitetura de implementação

```
                ┌───────────── ferrule-syntax ─────────────┐
 .fe ──► lexer ─► parser (recursive descent + Pratt) ─► CST lossless (rowan)
                └───────────────────┬──────────────────────┘
                                    ▼
                        ferrule-hir (resolução de nomes, desugaring)
                                    ▼
                        ferrule-types (inferência bidirecional,
                                       checagem contra interfaces do host)
                                    ▼
                        ferrule-ir (SSA simples, análise de RC/escape)
                          │                         │
                          ▼                         ▼
              ferrule-bytecode (registradores)   ferrule-jit (Cranelift, opcional)
                          │                         │
                          └──────────┬──────────────┘
                                     ▼
                         ferrule-vm (stackless, fuel, heap RC)
                                     ▲
              ferrule-derive  ───────┘   (macros: Script, module)
              ferrule-lsp / ferrule-fmt / ferrule-dap / ferrule-cli
```

### 4.1 Front-end

- **CST lossless com `rowan`**, a mesma abordagem do rust-analyzer. O mesmo parser serve compilador, formatador e LSP, e é tolerante a erros: produz árvore mesmo com código quebrado.
- **Consultas incrementais com `salsa`** no LSP. No compilador embarcado, um caminho direto sem salsa, para manter o binário leve.
- **Diagnósticos no estilo `ariadne`/`miette`**, com spans e sugestões ("você quis dizer `position`?").

### 4.2 Representação de valores

**v1:** `Value` de 16 bytes, um enum com tag.
```rust
enum Value {            // 16 bytes
    Unit, Bool(bool), Int(i64), Float(f64), F32(f32),
    Vec3([f32; 3]),     // 12 bytes inline: sem alocação para matemática de jogo
    Str(RcStr),         // small-string optimization até 14 bytes
    List(Rc<ListObj>), Map(Rc<MapObj>), Obj(Rc<StructObj>),
    Class(Rc<RefCell<ClassObj>>), Handle(HandleId), Fn(Rc<Closure>), ...
}
```
Mesmo com tag, como os tipos são conhecidos estaticamente, **os opcodes são tipados** (`ADD_I`, `ADD_F`, `ADD_V3`). Não há despacho por tag em operações aritméticas, e a tag serve só para drop, debug e `any`.

**v2 (otimização):** registradores sem tag (8 bytes) com um *mapa de slots* por função, que indica quais registradores contêm ponteiros RC, à la stack maps. Corta pela metade a banda de memória.

### 4.3 VM

- **Baseada em registradores**, com instruções de 32 bits (formato `op:8 a:8 b:8 c:8` / `op:8 a:8 bx:16`), como Lua 5.x. Gera menos instruções que uma VM de pilha (Rune, por exemplo).
- **Stackless:** os frames vivem num `Vec<Frame>` no heap, e chamadas script→script não recursam no Rust. Isso dá:
  - fuel exato (decrementado por bloco básico, não por instrução, para ser barato);
  - corrotinas gratuitas (uma corrotina é só um `Vec<Frame>` separado);
  - serialização do estado de execução;
  - impossibilidade de estourar a pilha do Rust com recursão do script.
- **Dispatch:** um `loop { match op { ... } }`, que o LLVM compila em jump table. Quando `explicit_tail_calls` (`become`) estabilizar, migra-se para *tail-call threading*. Superinstruções (`LOAD_FIELD_ADD`, `CMP_JMP`) são escolhidas a partir de perfis reais.
- **Sem inline caches:** acesso a campo é offset fixo resolvido em compilação. Essa é a grande vantagem sobre linguagens dinâmicas embarcadas.
- **Chamada ao host:** uma tabela de `fn(&mut CallCtx, &[Value]) -> Result<Value, Trap>` gerada pelas macros, com índice resolvido no link-time do módulo e sem lookup por string em runtime.

### 4.4 Tiers de execução

| Tier | Quando | Disponível em |
|---|---|---|
| **Interpretador** | sempre | todas as plataformas, inclusive iOS, consoles e wasm |
| **JIT Cranelift** (feature `jit`) | funções quentes ou anotadas com `@hot` | desktop/servidor x64 e arm64 |
| **AOT → Rust** (futuro, `ferrule build --emit-rust`) | build de release de jogos em consoles | qualquer lugar que compile Rust |

O AOT para Rust é uma vantagem particular de tipagem estática em ecossistema Rust: o script vira código Rust comum, compilado junto com o jogo, e perde-se só o hot reload.

### 4.5 Segurança da implementação

- `#![forbid(unsafe_code)]` em syntax, hir, types e compiler. O `unsafe` fica restrito a pontos auditados da VM (por exemplo, `get_unchecked` em registradores *depois* de um verificador provar os índices).
- **Não há carregamento de bytecode não confiável.** O cache de bytecode é endereçado por hash do código-fonte mais a versão do compilador, e é revalidado. Código de terceiros sempre entra como fonte. Alternativa: um verificador de bytecode, como o da JVM.
- **Fuzzing contínuo** (`cargo-fuzz`) em parser, type checker e VM, com o invariante "nenhuma entrada causa panic no host".
- **Testes diferenciais:** cada programa do corpus roda no interpretador e no JIT, e os resultados precisam ser idênticos.

---

## 5. Embedding: a API do host

O objetivo é que a API Rust seja tão agradável quanto a de Rhai, mas tipada como a de Roto.

### 5.1 Expondo tipos

```rust
use ferrule::prelude::*;

/// Tipo-valor: copiado na fronteira. Precisa ser `Copy` ou `Clone` e pequeno.
#[derive(Script, Clone, Copy)]
#[script(value, name = "Vec3")]
pub struct Vec3 { pub x: f32, pub y: f32, pub z: f32 }

/// Handle: o script recebe só um ID opaco. Não precisa de `Clone`.
/// O dado real fica no host (ECS, arena...).
#[derive(Script)]
#[script(handle)]
pub struct Entity(hecs::Entity);

/// Dados: copiado (convertido) na fronteira; o script vê como struct.
#[derive(Script, Clone)]
#[script(data)]
pub struct Config { pub speed: f32, pub aggro_radius: f32 }
```

Três modos explícitos de cruzar a fronteira, porque o erro clássico das libs existentes é tratar tudo como `UserData` opaco:

| Modo | Semântica | Uso típico |
|---|---|---|
| `value` | cópia bit a bit, armazenado inline no `Value` | Vec3, Color, ids |
| `data` | conversão estrutural ↔ struct de script | configs, eventos, DTOs |
| `handle` | ID opaco; métodos delegam ao host com `&mut Ctx` | entidades, assets, conexões |

### 5.2 Expondo funções: contexto injetado, não `'static`

O problema central de embedding em Rust é que o script quer mexer em `&mut World`, mas a VM não pode guardar essa referência. A solução é que **o host empresta o contexto pela duração da chamada**:

```rust
pub struct Game { pub world: hecs::World, pub audio: Audio }

#[ferrule::module(name = "game", ctx = Game)]
impl GameApi {
    /// Exposta como `game::spawn(prefab: string, at: Vec3) -> Entity`
    fn spawn(ctx: &mut Game, prefab: &str, #[named] at: Vec3) -> Entity { ... }

    fn play_sound(ctx: &mut Game, name: &str, #[named] at: Option<Vec3>) { ... }

    /// Método em handle: `entity.pos` no script
    #[getter]
    fn pos(ctx: &Game, this: Entity) -> Vec3 { ... }

    /// Pode falhar: vira Result no script
    fn load_level(ctx: &mut Game, path: &str) -> Result<Level, String> { ... }
}

#[ferrule::module(name = "game::time", ctx = Game)]
impl TimeApi {
    /// Função que suspende a corrotina chamadora
    fn wait(_ctx: &mut Game, seconds: f32) -> Suspend<()> {
        Suspend::new(WaitReason::Seconds(seconds))
    }
}
```

O `ctx = Game` é um parâmetro de tipo do `Engine<Game>`. Na hora da chamada, o host passa `&mut Game`, e não há `RefCell`, `Arc<Mutex<>>` nem `'static` forçado.

### 5.3 Carregando e chamando scripts

```rust
let mut engine: Engine<Game> = Engine::builder()
    .module(GameApi::module())
    .module(TimeApi::module())
    .stdlib(Stdlib::CORE | Stdlib::MATH | Stdlib::LOG)
    .limits(Limits {
        fuel_per_call: 1_000_000,
        heap_bytes: 64 << 20,
        max_call_depth: 256,
        max_string_len: 1 << 20,
    })
    .build();

let enemy = engine.load_file("scripts/enemy.fe")?;   // parse + typecheck + compile

// A assinatura é verificada AGORA, contra o tipo do script.
// Se o script declarar `on_update(self: Entity, dt: int)`, o erro aparece no load.
let on_update: ScriptFn<(Entity, f32, Config), ()> = enemy.get("on_update")?;

// No loop do jogo:
for (e, cfg) in enemies {
    match on_update.call(&mut game, (e, dt, cfg.clone())) {
        Ok(()) => {}
        Err(err) => tracing::error!("{}", err.render()),  // com backtrace e trecho do código
    }
}

// Corrotinas:
let intro: ScriptFn<(Entity,), ()> = enemy.get("intro")?;
let mut task = intro.spawn((boss,));               // ainda não executou
// a cada frame:
match task.resume(&mut game)? {
    Step::Yielded(WaitReason::Seconds(s)) => scheduler.sleep(task, s),
    Step::Done(()) => {}
}
```

### 5.4 Interfaces geradas: o LSP conhece o host

`ferrule-bindgen` (um `build.rs` ou `cargo ferrule stubs`) gera arquivos `.fei` (interfaces) a partir dos `#[ferrule::module]`:

```rust
// game.fei: gerado, não editar
module game
pub fn spawn(prefab: string, at: Vec3) -> Entity
handle Entity {
    pos: Vec3 { get }
    fn move_towards(target: Vec3, step: float)
}
```

O autor do script (ou do plugin de terceiros) recebe autocompletar, docs e erros de tipo no editor **sem ter o código do host**. Para um ecossistema de plugins, essa é a diferença entre "adivinhar a API" e "programar contra um SDK".

### 5.5 Plugins: manifesto e versionamento

```toml
# plugin.toml
[plugin]
name = "hello"
version = "1.2.0"
entry = "src/main.fe"
api = "myapp-plugin-api@^3.1"     # versão semântica da interface do host

[capabilities]                    # o host decide se concede
requires = ["chat.send", "storage.kv"]
optional = ["http.fetch"]
```

O host compara `api` com a versão do `.fei` que expõe, aplica a política de capacidades (o plugin simplesmente **não vê** módulos não concedidos, e o `use http` falha em compilação) e instancia **uma VM por plugin** (isolamento de heap, fuel e falhas).

---

## 6. Hot reload com preservação de estado

```rust
state {
    var kills: int = 0
    var visited: Set<string> = Set()
    var boss_phase: Phase = Phase::One
}

@migrate(from: 2)
fn migrate_state(old: any) -> State {
    // chamada se o schema do `state` mudou de forma incompatível
    State { kills: old.kills as? int ?? 0, visited: Set(), boss_phase: Phase::One }
}
```

Fluxo do `engine.reload(module)`:
1. Compila a nova versão. **Se falhar, a versão antiga continua rodando** e o erro é reportado.
2. Faz o diff do schema de `state`. Campos com mesmo nome e tipo são preservados, campos novos recebem o valor padrão e campos removidos ou com tipo mudado disparam `@migrate`, ou o reset desse campo com um aviso.
3. Verifica todos os `ScriptFn<Args, Ret>` vivos no host contra as novas assinaturas. Os incompatíveis são invalidados com erro claro.
4. Corrotinas em andamento continuam na **versão antiga do código** até terminarem (os frames referenciam o bytecode antigo, mantido vivo por RC). Isso evita o pesadelo de mapear o PC de uma versão para outra.

---

## 7. Sandboxing e limites

| Mecanismo | Detalhe |
|---|---|
| **Capacidades** | nada é ambiente; módulos só existem se o host registrou e concedeu |
| **Fuel** | contador decrementado por bloco básico e por chamada ao host (com custo configurável por função). Ao zerar, há trap ou *yield* (o host escolhe: matar ou continuar no próximo frame) |
| **Memória** | alocador contabilizado por VM, que dá trap ao exceder `heap_bytes` |
| **Profundidade** | limite de frames (a VM é stackless, então é só um contador) |
| **Tamanhos** | limites de string, lista e mapa para evitar DoS por construção de valores gigantes |
| **Parser** | limites de profundidade de aninhamento e de tamanho do fonte, contra DoS no compilador |
| **Interrupção** | `InterruptHandle` (`Send`) permite que outra thread peça parada (watchdog) |

**Modelo de ameaça explícito.** Ferrule protege o host contra scripts **buggy ou maliciosos** em termos de memória, CPU e acesso a APIs. Não protege contra side channels (Spectre). Para código hostil de alto risco, a recomendação é rodar a VM inteira dentro de wasm (Ferrule compila para `wasm32` porque é Rust puro) ou num processo separado.

---

## 8. Determinismo

`Engine::builder().deterministic(true)`, ou `@deterministic` por módulo, garante a mesma saída bit a bit em qualquer plataforma, dado o mesmo input:

- `Map` e `Set` iteram em **ordem de inserção** sempre, não só no modo determinístico. A ordem de hash nunca vaza para o script.
- Funções transcendentais (`sin`, `pow`, `exp`) usam a crate `libm` (implementação em software, idêntica em todos os alvos) em vez das intrínsecas da plataforma. `+ - * / sqrt` IEEE já são determinísticos, e o JIT é configurado **sem FMA** nesse modo.
- `rand` só aceita seed explícita, e `time::now` vem do host (tempo de simulação, não relógio de parede).
- Funções do host podem ser marcadas `#[nondeterministic]`. Um módulo `@deterministic` que as use **falha na compilação**.

**O que isso destrava:** replays a partir só dos inputs, lockstep multiplayer (RTS) e **rollback netcode**. Como o heap usa COW e a VM é stackless, `vm.snapshot()` é barato (estruturas persistentes compartilhadas) e `vm.restore(snap)` volta no tempo. Poucas linguagens embarcáveis oferecem isso de forma nativa.

---

## 9. Ferramentas

| Ferramenta | Escopo v1 |
|---|---|
| `ferrule-lsp` | diagnósticos, autocompletar (inclusive APIs do host via `.fei`), hover com tipos, go-to-definition, rename |
| `ferrule fmt` | formatador sem configuração, sobre o CST lossless |
| `ferrule repl` | REPL com o host simulado (stubs a partir do `.fei`) |
| `ferrule-dap` | breakpoints, step, inspeção de locais. A VM stackless facilita, porque pausar é só não continuar o loop |
| `ferrule test` | `@test fn ...` dentro dos scripts, rodando com host mock |
| Profiler | hooks de amostragem por função e integração com `tracing` e Tracy |
| Extensões | VS Code e Zed (tree-sitter grammar mais LSP) |

---

## 10. Metas de desempenho (para guiar decisões, não marketing)

| Métrica | Alvo |
|---|---|
| Interpretador em benchmarks clássicos (fib, nbody, binary-trees) | **≤ 1,5× o tempo do Lua 5.4** |
| Com JIT em código numérico | próximo de LuaJIT/Luau-native (0,3–0,6× Lua) |
| Chamada host→script com args `value` | **< 50 ns**, zero alocações |
| Chamada script→host | < 20 ns mais o custo da função |
| Compilação (parse + check + bytecode) | > 200 mil linhas/s, para hot reload instantâneo |
| Overhead de memória por VM vazia | < 64 KiB (milhares de VMs para plugins e entidades são viáveis) |
| Pausas de GC | **zero** (RC determinístico; o detector de ciclos é opt-in e incremental) |

A referência de medição é estender o [script-bench-rs](https://github.com/khvzak/script-bench-rs) com Ferrule e comparar com Rhai, Rune, mlua (Lua 5.4/Luau) e Roto. Isso precisa entrar na CI desde o primeiro protótipo.

---

## 11. Roadmap

**Fase 0: protótipo de risco (validar as apostas)**
- Parser mais checker para um subconjunto (int/float/bool, fn, struct, if/while), VM de registradores e uma macro `#[ferrule::module]` mínima.
- **Critério de saída:** fib(30) a ≤ 2× Lua 5.4 e chamada host→script abaixo de 100 ns. Se a VM não chegar perto, revisar a representação de valores antes de seguir.

**Fase 1: MVP utilizável**
- Tipos completos (enum, match, genéricos, `T?`, `Result`, closures), listas e mapas com COW, strings.
- Os três modos de interop (`value`, `data`, `handle`), `ScriptFn<A, R>` tipado e `Ctx` injetado.
- Fuel, limites, traps com backtrace e diagnósticos bonitos.
- **Validação:** embarcar num jogo pequeno com Bevy ou macroquad e num bot de chat com plugins.

**Fase 2: diferenciais**
- Corrotinas e `Suspend`, hot reload com `state` e migração.
- LSP, formatador e geração de `.fei`.
- Modo determinístico e snapshot/restore.

**Fase 3: desempenho e alcance**
- Registradores sem tag, superinstruções e elisão de RC.
- JIT Cranelift opcional, testes diferenciais e fuzzing contínuo.
- DAP (depurador) e profiler.

**Fase 4: futuro**
- AOT → Rust para consoles, traits com tipos associados e um ecossistema de pacotes, se fizer sentido.

---

## 12. Riscos e questões em aberto

1. **RC versus desempenho.** O tráfego de inc/dec pode custar 10–30% em código com muitas referências. Mitigações: elisão no compilador, tipos-valor inline e borrow de parâmetros. *Medir cedo.*
2. **`class` e ciclos.** Se os usuários abusarem de `class`, aparecem vazamentos. Mitigações: detector em debug, lint "prefira struct" e `weak` ergonômico. Questão aberta: vale ter um coletor de ciclos de backup ligado por padrão?
3. **Tipagem estática *versus* sensação de script.** Há o risco de parecer "Rust chato". Mitigações: inferência agressiva, `any` para dados dinâmicos, mensagens de erro excelentes e REPL. Teste de fogo: um designer de jogo sem formação em Rust consegue escrever um comportamento de NPC em 10 minutos?
4. **Escopo.** Uma linguagem completa (linguagem, VM, LSP, JIT) é um projeto de anos. O roadmap corta propositalmente o JIT, o AOT e o DAP para depois do MVP. A pergunta honesta a fazer antes de começar: *o seu caso de uso realmente não é atendido por Rhai, Rune, Roto ou mlua+Luau?* Se as respostas forem "preciso de tipos verificados contra o host, corrotinas, determinismo e zero GC, tudo junto", então Ferrule faz sentido.
5. **Generics sem monomorfização.** Com representação uniforme isso é simples, mas impede especialização (`[f32]` compacto). Possível solução futura: especializar só listas de tipos-valor primitivos.
6. **Corrotinas e o borrow do contexto.** Uma corrotina suspensa não pode segurar `&mut Game`, já que o ctx é reinjetado em cada `resume`. Isso é correto, mas precisa ser bem explicado na documentação, porque handles podem ter ficado inválidos entre frames (entidade destruída). Handles geracionais resolvem: acessar um handle morto gera trap, não UB.

---

## 13. Decisões em uma página

| Decisão | Escolha | Alternativa rejeitada | Por quê |
|---|---|---|---|
| Tipagem | estática + inferência local | dinâmica / gradual | contrato com o host, LSP, opcodes tipados, erros no load |
| Memória | valor + COW + RC, `class` opt-in | GC de tracing | zero pausas, drop determinístico, interop com Rc |
| Execução | VM de registradores stackless | AST walker / VM de pilha | velocidade, fuel exato, corrotinas, serialização |
| JIT | opcional (Cranelift) | obrigatório | iOS e consoles proíbem JIT |
| Interop | value / data / handle + Ctx injetado | tudo como UserData `'static` | sem RefCell/Arc no host, sem `Clone` forçado |
| Globais | nenhum; `state {}` explícito | ambiente global mutável | otimização, sandbox, hot reload |
| Concorrência | uma VM por thread, isoladas | threads no script | simplicidade, determinismo |
| Erros | Result/Option + traps que nunca dão panic no host | exceções | explícito, seguro |
| Sintaxe | Rust-like sem `;`/`mut`/lifetimes | Lua-like / Python-like | familiar para quem escreve o host |

---

## Fontes consultadas

- [Introducing Roto: A Compiled Scripting Language for Rust (NLnet Labs)](https://blog.nlnetlabs.nl/introducing-roto-a-compiled-scripting-language-for-rust/)
- [One year of Roto (NLnet Labs, mai/2026)](https://blog.nlnetlabs.nl/one-year-of-roto-the-compiled-scripting-language-for-rust)
- [Why Roto (documentação)](https://roto.docs.nlnetlabs.nl/en/stable/overview/why_roto.html)
- [FOSDEM 2026: calling JIT-compiled scripts from Rust (Roto)](https://fosdem.org/2026/events/attachments/DS7LFX-rust-roto-calling-jit-compiled-scripts/slides/266265/roto_fo_cea5k2t.pdf)
- [Rhai](https://rhai.rs)
- [script-bench-rs](https://github.com/khvzak/script-bench-rs)
- [A Survey of Rust Embeddable Scripting Languages (2020)](https://boringcactus.com/2020/09/16/survey-of-rust-embeddable-scripting-languages.html)
- [Luau: How we make Luau fast](https://luau.org/performance)
- [Luau: origins and evolution](https://luau.org/news/2022-11-04-luau-origins-and-evolution/)
- [Luau Native Code Generation Preview](https://devforum.roblox.com/t/luau-native-code-generation-preview-studio-beta/2572587/1)
- [Luau Recap: July 2024](https://luau.org/2024/07/23/luau-recap-july-2024.html)
- Também referenciados a partir de conhecimento prévio: Piccolo (VM Lua stackless em Rust, `gc-arena`), Rune, Steel, mlua, wasmtime (fuel / Component Model), Swift (valor + COW), Koka/Perceus (RC com reuso), Lobster (elisão de RC), rust-analyzer (`rowan`, `salsa`).
