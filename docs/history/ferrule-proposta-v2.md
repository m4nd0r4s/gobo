# Ferrule v2: proposta revisada de linguagem de script embarcável para Rust

> *Ferrule*: o anel de metal que une duas peças, como a virola de um lápis.
> Extensão: `.fe` · Crate: `ferrule` · Estado: proposta de design v2 (pós-revisão por 10 experimentos mentais)
> Revisão da v0.1 que originou esta versão: [ferrule-review-v1.md](file:///Users/diogoleite/.t3/scratch/2026-12-02-eu-queria-pensar-em-uma-0ee118b3/ferrule-review-v1.md)

---

## O que mudou da v0.1 para a v2

Esta versão incorpora múltiplas rodadas de revisão e testes mentais para eliminar contradições internas e armadilhas de implementação:

1. **Modelo de instâncias vs `state {}`:** separação clara entre `state {}` (singleton por VM) e `@export struct` (instâncias por entidade dentro de uma única VM), eliminando a necessidade de criar milhares de VMs para entidades de jogo.
2. **Representação de valores da VM:** troca de `enum Value` de 16 bytes por **slots uniformes de 64 bits não-tagueados com segregação `prim | rc`** e monomorfização leve por *layout-shape*. Resolve de uma vez `Vec4`/`Quat`, `Option<T>` sem alocação, `fib(30)` competitivo com Lua 5.4 e mapeamento direto para JIT.
3. **Ponto flutuante único na superfície:** `float` (`f64`) é o único tipo de ponto flutuante ergonômico nos scripts; `Vec2/3/4` e `Quat` armazenam `f32` internamente (compatíveis com `glam`/GPU) com API em `float` e conversão IEEE determinística.
4. **Ownership explícito na API Rust (sem `RefCell` oculto):** `ScriptFn` e `ScriptMethod` são descritores imutáveis; a execução passa `&mut Vm` explicitamente (`vm.call(&mut game, &fn_handle, args)`). Reentrância usa `CallCtx<Game>` explícito no mesmo stack de frames, sem risco de *borrow panic*.
5. **Dois modos de handle opaco:** `#[script(handle)]` para IDs `Copy + Eq` inline (ex.: `Entity`, zero alocação) e `#[script(resource)]` para recursos próprios com fila determinística de `drop` drenada com `&mut Game`.
6. **Mutabilidade e COW corretos:** introdução de `var self` em métodos, `var` explícito no *call site* (`inout`), e instruções de caminho de *l-value* para mutações aninhadas (`grid[0].push(99)`).
7. **Efeito `may_yield` inferido + `Suspend<Yield, Resume>`:** funções privadas inferem `may_yield` (zero coloração viral); funções `pub` usam `pub coro fn` quando suspendem, permitindo validação no carregamento (`get_fn` vs `get_coro`) e **restringindo o JIT a funções `!may_yield`**. Hot reload aborta com segurança corrotinas que apontem para slots de `state` incompatíveis.
8. **Segurança e determinismo blindados:** `DropQueue` iterativo (impede stack overflow em cadeias profundas de `Rc`), alocador contabilizado único (`VmHeap`) em toda a stdlib, e *undo-log* por época para `snapshot()` funcionar com `class` e closures.
9. **Escopo realista por marcos:** corte rígido entre Fase 0 (spike de 2–3 semanas), Núcleo v1, v1.5 e v2 (JIT, DAP, AOT).

---

## 0. Resumo executivo

Ferrule é uma linguagem **estaticamente tipada com inferência local**, **semântica de valor com copy-on-write (COW) e contagem de referências (RC)**, executada numa **VM de registradores *stackless* de slots segregados (`prim | rc`)**. Foi projetada para ser embarcada em aplicações Rust: game engines, sistemas de plugins, regras de negócio e automação segura.

Os seis pilares, em ordem de prioridade:

1. **Interop com Rust sem fricção e sem `RefCell` oculto.** `#[derive(Script)]` e `#[ferrule::module]`. Assinaturas e efeitos verificados *no carregamento*; o contexto `&mut Game` é emprestado a cada chamada.
2. **Previsibilidade.** Zero pausas de GC de tracing, destruição determinística e modo de execução determinístico bit a bit (para replays, lockstep e rollback netcode).
3. **Segurança e sandboxing por capacidades.** Sem ambiente global; o script só enxerga os módulos concedidos. Limites de *fuel*, memória (`VmHeap`), profundidade e *drop* iterativo garantem que nenhum script cause `panic`, OOM descontrolado ou stack overflow no host.
4. **Corrotinas *stackless* nativas e tipadas.** `wait(1.5)` ou `ui::choose(...)` suspendem e retomam com valor tipado via `Task<Yield, Resume, Ret>`.
5. **Hot reload seguro com estado.** Preserva `state {}` e instâncias `@export struct`, com `@migrate` para mudanças de schema e proteção contra desalinhamento de corrotinas ativas.
6. **Ferramentas ancoradas na tipagem estática.** Geração automática de interfaces `.fei` a partir do código Rust, permitindo autocompletar e checagem de tipos no LSP para scripts e plugins de terceiros.

---

## 1. Pesquisa: o espaço de design em Rust

| | Tipagem | Execução | Interop Rust | Corrotinas | Sandbox | Hot reload | Lacuna principal |
|---|---|---|---|---|---|---|---|
| **Rhai** | dinâmica | AST walker | excelente | não nativas | ops, depth, tamanho | recompila | lenta; erros só em runtime |
| **Rune** | dinâmica | VM de pilha | boa (macros) | sim (generators) | parcial | sim | dinâmica; sintaxe verbosa |
| **Roto** (NLnet Labs) | **estática** | **JIT Cranelift** | tipos `Clone`/`Copy` | não | escopo restrito | sim | sem corrotinas; exige `Clone` |
| **mlua + Luau** | gradual | VM C / native | FFI (`UserData`) | sim | bom (Luau) | manual | dependência C; fronteira não tipada no Rust |
| **Piccolo** | dinâmica (Lua) | VM *stackless* Rust | `gc-arena` | sim | fuel nativo | — | dinâmica; GC próprio |
| **Wasmtime** | via linguagem fonte | AOT/JIT | Component Model | via async | excelente | módulo inteiro | exige toolchain externa; pesado para scripts |

**Onde Ferrule se encaixa:** ergonomia próxima a Rhai, contratos tipados de fronteira e compilação rápida como Roto, execução *stackless* com fuel e corrotinas inspirada em Piccolo, e modelo de valor + COW inspirado em Swift e Koka (Perceus).

---

## 2. Não-objetivos

- **Não** substituir Rust: sem lifetimes, sem borrow checker manual, sem `unsafe`.
- **Não** ter macros procedurais, metaprogramação em tempo de compilação ou reflexão arbitrária em v1.
- **Não** ter threads compartilhadas dentro do script: concorrência entre scripts = múltiplas VMs isoladas.
- **Não** ser uma linguagem standalone com gerenciador de pacotes próprio em v1: o host é o ecossistema.
- **Não** usar `nightly` Rust como requisito (tudo deve compilar e atingir as metas em **Rust estável**).

---

## 3. A linguagem

### 3.1 Um primeiro olhar (comportamento por entidade + corrotina)

```rust
// enemy.fe: uma VM carrega o módulo e hospeda centenas de instâncias `Enemy`
use game::{Entity, Vec3, spawn, play_sound}
use game::time::wait

struct Config {
    speed: float = 4.0,
    aggro_radius: float = 12.0,
}

enum Mood {
    Idle,
    Chasing(target: Entity),
    Fleeing { from: Vec3, until: float },
}

// Singleton por VM (opcional): sobrevive a hot reload
state {
    var total_kills: int = 0
}

// Instância por entidade: o host cria e associa uma por inimigo
@export
struct Enemy {
    mood: Mood = Mood::Idle,
    kills: int = 0,
}

impl Enemy {
    pub fn on_update(var self, entity: Entity, dt: float, cfg: Config) {
        let target = entity.nearest_player() ?? return
        let dist = (target.pos - entity.pos).length()

        if dist < cfg.aggro_radius {
            self.mood = Mood::Chasing(target)
            entity.move_towards(target.pos, cfg.speed * dt)
        }
    }

    pub fn on_death(var self, entity: Entity) {
        self.kills += 1
        total_kills += 1
        play_sound("death_{entity.kind}", at: entity.pos)
        for i in 0..3 {
            // `0` é literal polimórfico aceito como float; `(i as float)` é explícito
            spawn("coin", at: entity.pos + Vec3(0, (i as float) * 0.5, 0))
        }
    }
}

// Corrotina: `pub coro fn` marca ponto de entrada que pode suspender
pub coro fn boss_intro(boss: Entity) {
    boss.play_anim("roar")
    wait(1.5)
    boss.set_invulnerable(false)
}
```

### 3.2 Princípios de sintaxe e mutabilidade

- **Familiar para quem escreve Rust, leve para quem escreve scripts:** `fn`, `struct`, `enum`, `match`, `impl`, `use`, `pub`, `?`, `??`, closures `|x| x + 1`.
- **Sem `;` obrigatório:** quebra de linha encerra instruções (continuação automática após operador binário, `(`, `[`, `,` ou `.`).
- **Sem `mut`, sem `&`:** usa-se `let` (imutável) e `var` (mutável).
- **Mutação explícita em assinaturas e chamadas:**
  - Métodos mutantes declaram `var self` (`fn push(var self, item: T)`). Chamar método `var self` sobre um `let` é erro de compilação.
  - Parâmetros `inout` em funções declaram `var` na assinatura **e no call site**:
    ```rust
    fn apply_damage(var stats: Stats, amount: float) { stats.hp -= amount }
    apply_damage(var player_stats, 12.5)   // visível na chamada que `player_stats` muda
    ```
- **Argumentos nomeados e padrões:** `spawn("coin", at: pos)`.
- **Interpolação de strings:** `"hp: {stats.hp}"` (compila para buffer pré-dimensionado sem concatenação quadrática).
- **Tudo é expressão:** `if`, `match`, blocos e `return` (tipo divergente `!`, permitindo `x ?? return`).

### 3.3 Sistema de tipos

**Estático, com inferência local bidirecional.** Funções `pub` exigem anotação de parâmetros e retorno; variáveis locais, closures e funções privadas podem omitir tipos.

| Categoria | Tipos | Representação na VM |
|---|---|---|
| Primitivos | `bool`, `int` (`i64`), `float` (`f64`), `char`, `string` | `bool`/`int`/`float`/`char`: 1 slot `prim`; `string`: 1 slot `rc` (`RcStr`) |
| Matemática (stdlib `math`) | `Vec2`, `Vec3`, `Vec4`, `Quat`, `Color` | 1–2 slots `prim` inline (`f32` compacto por trás, API em `float`) |
| Compostos | tuplas `(A, B)`, listas `[T]`, mapas `Map<K, V>`, `Set<T>` | tupla pequena inline; coleções: 1 slot `rc` COW |
| Opcionais e erros | `T?` (`Option<T>`), `Result<T, E>` | **inline** via niche (`0` para RC/handle) ou `1 + slots(T)` (zero alocação de heap) |
| Usuário | `struct` (valor COW), `enum` (soma), `class` (ref) | `struct`/`enum` pequenos sem RC: inline `prim`; caso contrário 1 slot `rc` |
| Funções e interfaces | `fn(A) -> B`, `coro fn(A) -> B`, `trait`, `dyn Trait` | closure: 1 slot `rc`; `dyn Trait`: fat ptr COW (ou ref se `class`) |
| Host | `#[script(handle)]` (ID `Copy`), `#[script(resource)]` (RC), `#[script(value)]`, `#[script(data)]` | `handle`: 1 slot `prim`; `value` pequeno: 1–3 slots `prim`; `resource`/`data`: `rc` |
| Escape hatch | `any` com downcast `x as? Config` | caixa RC `(TypeId, payload)` só quando usado |

**Decisões numéricas (corrigindo a v0.1):**
- Existe **um único inteiro (`int` = `i64`)** e **um único float (`float` = `f64`)** na linguagem.
- Overflow em `int` e divisão por zero geram **trap** (wrap explícito via `wrapping_add`).
- Não há coerção implícita entre `int` e `float` (`i as float`). Literais numéricos sem sufixo inferem o tipo pelo contexto (`Vec3(0, 1, 0)` aceita `0` e `1` como `float`).
- `Vec2/3/4`, `Quat` e `Color` armazenam `f32` internamente (2 slots `prim` para `Vec4`/`Quat` = 16 bytes, zero alocação de heap!), mas seus construtores, campos (`.x`, `.y`, `.z`, `.w`) e operadores escalares recebem e devolvem `float` com conversão IEEE 754 `f64 <-> f32` determinística.
- Na fronteira Rust, `i8..i64`, `u8..u32` e `usize` mapeiam para `int` com **checagem de faixa na fronteira** (`Trap::IntOutOfRange`); `f64` mapeia 1:1 para `float`, e `f32` converte `f64 <-> f32` de forma explícita e documentada.

**Genéricos e `trait`:**
- Funções e tipos genéricos (`fn first<T>(xs: [T]) -> T?`) são **monomorfizados por forma de layout** (*layout-shape*: quantidade de slots `prim` e `rc` e `TypeDesc`). Funções sobre `int` e `float` compartilham a mesma forma `(1 prim, 0 rc)`; funções sobre `string` e `List` compartilham `(0 prim, 1 rc)`. Isso mantém o código compacto **e** permite registradores não-tagueados sem boxing.
- `trait` suporta métodos (inclusive `var self`) e implementações locais pela regra de coerência estilo Rust (ou o `trait` ou o tipo deve pertencer ao pacote/script).

```rust
// Contrato de plugin gerado em .fei a partir de Rust
trait Plugin {
    fn name(self) -> string
    fn on_load(var self, ctx: PluginCtx) -> Result<(), string>
    fn on_command(var self, ctx: PluginCtx, cmd: string, args: [string]) -> bool
}

@export
struct HelloPlugin {
    count: int = 0,
}

impl Plugin for HelloPlugin {
    fn name(self) -> string { "hello" }
    fn on_load(var self, ctx: PluginCtx) -> Result<(), string> {
        ctx.log("carregado!")
        Ok(())
    }
    fn on_command(var self, ctx: PluginCtx, cmd: string, args: [string]) -> bool {
        if cmd == "hi" {
            self.count += 1
            ctx.reply("olá, {args.get(0) ?? "mundo"} (#{self.count})")
            return true
        }
        false
    }
}
```

### 3.4 Modelo de memória: valor + COW + RC, closures e ciclos

```rust
var grid = [[1, 2], [3, 4]]
var copy = grid           // O(1): incrementa RC da lista externa
copy[0].push(99)          // l-value path: clona só `copy` e `copy[0]` onde RC > 1
// grid == [[1, 2], [3, 4]]
// copy == [[1, 2, 99], [3, 4]]

var local = [1, 2, 3]
local.push(4)             // RC == 1 → muta in place (Perceus), zero cópias
```

- **Semântica de valor padrão (`struct`, `enum`, `[T]`, `Map`, `Set`, `string`):** toda atribuição ou passagem é cópia lógica; mutação usa caminho de *l-value* com verificação de unicidade (`rc == 1`) da raiz até a folha mutada. Argumentos de métodos mutantes (`a[0].push(a[0].len())`) são avaliados *antes* da aquisição exclusiva do caminho, evitando aliasing.
- **Closures:** capturam `let` por **valor** (zero célula no heap) e `var` que escapam por **referência** (`UpvalueCell`), com sintaxe opcional de captura por valor `[x] || ...` quando o autor quer congelar um `var`.
- **`class` (opt-in) e `weak T`:** para grafos e identidade compartilhada explicitamente.
- **Zero GC de tracing:** tudo usa RC não-atômico (uma VM = uma thread).
- **Tipos acíclicos vs cíclicos:** tipos puramente de valor sem `class` e sem closures recursivas são marcados estaticamente como `acyclic` — **nunca** podem formar ciclos e pagam zero overhead de detecção. Apenas `class` e `UpvalueCell` participam de ciclos.
- **Drop iterativo obrigatório:** a VM **nunca** usa `Drop` recursivo da pilha do Rust para objetos do script. Quando um RC zera, seus ponteiros filhos entram numa `drop_queue: Vec<ObjPtr>` no heap da VM e são liberados iterativamente. Uma lista encadeada de 1.000.000 de nós `class` não derruba o host com stack overflow.
- **Detector de ciclos (e coletor opcional em v2):** em modo debug, `vm.detect_cycles()` analisa apenas objetos `cyclic` (`class` / `UpvalueCell`) e reporta vazamentos com spans de alocação.

### 3.5 Erros e traps

1. **Erros esperados:** `Option<T>` (`T?`) e `Result<T, E>`.
   - `?` propaga `Option` apenas em função que retorna `Option` (e `Result` apenas em função que retorna `Result`).
   - Para `Option` dentro de função `-> ()` ou `-> Result`: usa-se `x ?? return` ou `x.ok_or("motivo")?`. Sem conversões mágicas `Option -> Result` inventando strings.
2. **Traps:** overflow de `int`, divisão por zero, índice inválido, `unwrap()` em `None`, fuel esgotado, memória excedida, handle morto ou `panic("...")` do script. Desenrolam apenas os frames da VM (limpando a faixa `rc` dos frames) e devolvem `Err(ScriptError)` com backtrace ao host. **Nunca geram `panic!` no host.**

### 3.6 Corrotinas e efeito `may_yield`

```rust
pub coro fn dialogue(npc: Entity, player: Entity) {
    npc.say("Olá, viajante.")
    wait_until(|| player.pressed("confirm"))
    let choice = ui::choose(["Comprar", "Sair"])    // suspende e recebe `int` no resume
    match choice {
        0 => shop::open(npc),
        _ => npc.say("Até mais."),
    }
}
```

- **Sem coloração viral interna:** funções privadas **inferem** o efeito `may_yield` pelo grafo de chamadas local do módulo. Funções `pub` que podem suspender declaram `pub coro fn` (e o tipo de função que pode suspender é `coro fn(...) -> ...`).
- **Por que isso é o melhor dos dois mundos:**
  - Helpers internos dentro do script nunca precisam de `async`/`await` em cascata.
  - `enemy_mod.fn_handle("on_update")` verifica **no carregamento** que `on_update` é `!may_yield` — um designer nunca consegue colocar acidentalmente um `wait(1.0)` no loop de 60 fps e só descobrir em runtime.
  - O compilador sabe exatamente quais funções são elegíveis para o **JIT** (`!may_yield`).
- **`wait_until` na stdlib Ferrule:** implementado sobre o primitivo `time::yield_frame()` (`while !pred() { yield_frame() }`), evitando closures atravessando FFI para suspender.
- **Integração `async` Rust (feature `async`):** `vm.run_async(&mut game, &mut task, driver)` ou `Future` sobre `Task` quando o yield for dirigido por um driver assíncrono do host.

### 3.7 Stdlib mínima e modular

| Módulo | Conteúdo | Padrão |
|---|---|---|
| `core` | `Option`, `Result`, iteradores, strings, listas, mapas, sets, conversões | sempre |
| `math` | `Vec2/3/4`, `Quat`, `Color`, trig **via `libm` determinística** | sim |
| `time` | `yield_frame`, `wait`, `wait_until`, `now` (fornecidos pelo host) | opt-in |
| `rand` | PRNG determinístico com seed explícita (sem entropia global) | opt-in |
| `json` | parse/serialize via alocador contabilizado `VmHeap` | opt-in |
| `log` | `debug`, `info`, `warn`, roteados para `tracing` | sim |

Não existem `fs`, `net`, `env` nem `process` na stdlib.

---

## 4. Arquitetura de implementação

```
                   ┌────────────── ferrule-syntax ──────────────┐
 .fe ──► lexer ───► parser (recursive descent + Pratt) ──► AST/CST
                   └────────────────────┬───────────────────────┘
                                        ▼
                            ferrule-hir (nomes, desugaring, l-value paths)
                                        ▼
                            ferrule-types (inferência bidirecional,
                                           efeito may_yield, contrato .fei)
                                        ▼
                            ferrule-ir (SSA simples, elisão de RC, layout-shape)
                                 │                             │
                                 ▼                             ▼
                   ferrule-bytecode (32-bit,         ferrule-jit (v2, Cranelift,
                    verificador estrutural)           apenas funções !may_yield)
                                 │                             │
                                 └──────────────┬──────────────┘
                                                ▼
                                    ferrule-vm (stackless, slots 64-bit prim|rc,
                                                VmHeap, DropQueue, UndoLog)
                                                ▲
                      ferrule-derive ───────────┘
```

*(Nota de implementação: na Fase 0 e v1 inicial, o parser produz AST direta com spans; `rowan` CST e `salsa` entram apenas quando o LSP incremental e o formatador exigirem árvore lossless, evitando peso prematuro no núcleo embarcado.)*

### 4.1 Representação de valores: slots 64-bit segregados (`prim | rc`)

Em vez de um `enum Value` de 16 bytes (que desperdiça banda, exige hacks para SSO e exclui `Vec4`/`Quat`), cada frame da VM opera sobre **uma única pilha contígua de slots de 64 bits (`Vec<u64>`)**, dividida por função em duas faixas estáticas:

```
Frame:  [ slots 0 .. prim_end  │  slots prim_end .. rc_end ]
          ▲ não-RC (raw u64)        ▲ ponteiros RC (0 = null/uninit)
```

1. **Faixa `prim` (`0..prim_end`):** `bool`, `int` (`i64`), `float` (`f64`), `char`, `Vec2` (1 slot), `Vec3`/`Vec4`/`Quat`/`Color` (2 slots), `#[script(handle)]` (1 slot), `#[script(value)]` pequeno. **Não precisam de zero-init na entrada nem de loop de `drop` na saída.** Funções puramente numéricas (`fib`, `nbody`) têm `prim_end == rc_end` e executam em velocidade nativa de array `[u64]`.
2. **Faixa `rc` (`prim_end..rc_end`):** ponteiros `NonNull<ObjHeader>` (ou `0`). Zerada em bloco na entrada da função (`fill(0)`) e varrida na saída/trap ignorando zeros — **zero bitmaps por PC, zero risco de ler lixo em trap/yield**.
3. **`Option<T>` sem alocação:** tipos `rc` e `handle` usam o nicho `0` = `None`; primitivos (`int?`, `Vec3?`) usam `1 + N` slots na faixa `prim`.
4. **`RcStr` (strings):** cabeçalho RC no `VmHeap` com comprimento + hash pré-computado; literais constantes do código apontam para strings imortais estáticas do módulo (RC = `IMMORTAL`, zero inc/dec).

### 4.2 VM *stackless* e otimização em Rust estável

- **Instruções de 32 bits** (`op:8 a:8 b:8 c:8` / `op:8 a:8 bx:16`, com prefixo `WIDE` raro se >256 slots).
- **Pilha contígua única** de registradores (`regs: Vec<u64>`) + pilha separada de metadados de frame (`frames: Vec<CallFrame>`, ~24 bytes por chamada). Sem alocar `Vec` por chamada!
- **Opcodes tipados e de l-value COW:** `ADD_I`, `ADD_F`, `ADD_V3`, `COW_LIST_SLOT`, `COW_STRUCT_FIELD`, `CMP_LT_I_JMP` (superinstruções para fechar a distância para `computed goto` em Rust estável).
- **Fuel por bloco básico:** decrementado na entrada de loops e chamadas (não em toda instrução).
- **Tail-call interno + reentrância segura:** chamadas recursivas em cauda reutilizam o frame; chamadas reentrantes do host (`CallCtx::call`) empilham frames sobre o topo atual e executam um sub-loop delimitado pela profundidade inicial (`base_depth`), sem `RefCell`.
- **Verificador de bytecode:** ~250 linhas que validam no carregamento limites de registradores, segregação `prim | rc`, alvos de salto e tabela de constantes, permitindo elidir checagens no hot loop com segurança auditável.

### 4.3 Tiers de execução

| Tier | Onde roda | Escopo | Marco |
|---|---|---|---|
| **Interpretador stackless** | todas as plataformas (desktop, iOS, consoles, `wasm32`) | toda a linguagem, corrotinas, snapshots | Fase 0 / v1 |
| **JIT Cranelift** (feature `jit`) | desktop/servidor x64 e arm64 | **apenas funções `!may_yield`** quentes / `@hot` | v2 |
| **AOT → Rust** (`ferrule build --emit-rust`) | builds de release em consoles | módulos compilados estaticamente (sem hot reload) | v2+ |

Restringir o JIT a funções `!may_yield` elimina completamente a necessidade de *stack-unwinding* nativo/OSR para corrotinas, mantendo compatibilidade total com `Task` e `vm.snapshot()`.

---

## 5. Embedding: a API do host Rust

### 5.1 Quatro modos explícitos de cruzar a fronteira

| Atributo | Semântica | Requisitos Rust | Representação na VM | Uso típico |
|---|---|---|---|---|
| `#[script(value)]` | cópia inline bit a bit | `Copy`, sem ponteiros, ≤ 24 bytes | 1–3 slots `prim` | `Vec3`, `Rect`, `Color`, `Uuid` |
| `#[script(data)]` | conversão estrutural ↔ `struct` do script | `Clone` ou campos `Script` | `StructObj` COW (ou inline) | `Config`, `DamageEvent`, DTOs |
| `#[script(handle)]` | ID opaco leve | `Copy + Eq` (≤ 8 bytes) | **1 slot `prim`, zero alocação** | `Entity`, `AssetId`, `BodyId` |
| `#[script(resource)]` | recurso próprio com ciclo de vida | sem `Copy`; limpeza via `Drop` ou `drop_queue` | 1 slot `rc` na `VmHeap` | `OwnedTexture`, `Socket`, `TempFile` |

```rust
use ferrule::prelude::*;

#[derive(Script, Clone, Copy)]
#[script(value, name = "Vec3")]
pub struct Vec3 { pub x: f32, pub y: f32, pub z: f32 }

#[derive(Script, Clone, Copy, PartialEq, Eq)]
#[script(handle)]
pub struct Entity(hecs::Entity);

#[derive(Script)]
#[script(resource)]
pub struct SoundHandle(u64);

#[derive(Script, Clone)]
#[script(data)]
pub struct Config { pub speed: f32, pub aggro_radius: f32 }
```

### 5.2 Expondo funções, suspensões tipadas e reentrância

```rust
pub struct Game { pub world: hecs::World, pub audio: Audio }

#[ferrule::module(name = "game", ctx = Game)]
impl GameApi {
    fn spawn(ctx: &mut Game, prefab: &str, #[named] at: Vec3) -> Entity { ... }
    fn play_sound(ctx: &mut Game, name: &str, #[named] at: Option<Vec3>) { ... }

    #[getter]
    fn pos(ctx: &Game, this: Entity) -> Vec3 { ... }

    /// Função de host que pode invocar callbacks de volta na mesma VM (reentrância segura)
    fn emit_event(call: &mut CallCtx<Game>, name: &str, payload: AnyValue) -> Result<(), Trap> {
        // `call.ctx()` dá `&mut Game`; `call.reenter(&handler, ...)` chama outro script `!may_yield`
        ...
    }
}

#[ferrule::module(name = "game::time", ctx = Game)]
impl TimeApi {
    /// Suspende com `WaitReason` e retoma recebendo `()`
    fn wait(_ctx: &mut Game, seconds: f64) -> Suspend<WaitReason, ()> {
        Suspend::new(WaitReason::Seconds(seconds))
    }

    fn yield_frame(_ctx: &mut Game) -> Suspend<WaitReason, ()> {
        Suspend::new(WaitReason::NextFrame)
    }
}

#[ferrule::module(name = "ui", ctx = Game)]
impl UiApi {
    /// Script vê `fn choose(options: [string]) -> int`; host retoma com `resume_with(..., idx)`
    fn choose(_ctx: &mut Game, options: Vec<String>) -> Suspend<WaitReason, i64> {
        Suspend::new(WaitReason::UiChoice(options))
    }
}
```

### 5.3 Carregando, instanciando e executando (ownership explícito)

```rust
let mut engine: Engine<Game> = Engine::builder()
    .module(GameApi::module())
    .module(TimeApi::module())
    .module(UiApi::module())
    .stdlib(Stdlib::CORE | Stdlib::MATH | Stdlib::LOG)
    .limits(Limits {
        fuel_per_call: 1_000_000,
        heap_bytes: 64 << 20,
        max_call_depth: 256,
        max_string_len: 1 << 20,
    })
    .on_resource_drop(|game, res| match res {
        ResourceDrop::SoundHandle(id) => game.audio.stop(id),
    })
    .build();

// Módulo compilado é imutável e compartilhável (`Arc`)
let enemy_mod = engine.load_file("scripts/enemy.fe")?;

// Verificação estática no load: `method` / `fn_handle` rejeita se `on_update` puder suspender!
let on_update: ScriptMethod<(Entity, f32, Config), ()> =
    enemy_mod.method("Enemy", "on_update")?;
let boss_intro: ScriptCoro<(Entity,), ()> =
    enemy_mod.coro("boss_intro")?;

// Uma única VM para o gameplay (ou 1 VM por plugin de terceiros)
let mut vm = engine.new_vm();
let mut goblin: InstanceHandle = vm.instantiate(&enemy_mod, "Enemy")?;

// Loop do jogo: borrow explícito, zero `RefCell`
for (e, mut inst, cfg) in enemies {
    if let Err(err) = vm.call_method(&mut game, &mut inst, &on_update, (e, dt, cfg.clone())) {
        tracing::error!("{}", err.render());
    }
}

// Corrotina com retomada verificada pelo tipo esperado na suspensão
let mut task: Task<WaitReason, ()> = vm.spawn(&boss_intro, (boss,))?;
match vm.resume(&mut game, &mut task)? {
    Step::Yielded(WaitReason::Seconds(s)) => scheduler.sleep(task, s),
    Step::Yielded(WaitReason::UiChoice(opts)) => ui.show(opts, task),
    Step::Done(()) => {}
}
// Quando a suspensão veio de `ui::choose`, retoma com o tipo esperado (`i64`):
// vm.resume_with(&mut game, &mut task, 2i64)?;
```

### 5.4 Interfaces `.fei` e Manifesto de Plugin

- `ferrule-bindgen` gera arquivos `.fei` a partir dos `#[ferrule::module]` (inclusive marcando `coro fn` e `#[nondeterministic]`). O LSP usa `.fei` para autocompletar APIs do host sem acesso ao código-fonte Rust.
- Plugins de terceiros usam `plugin.toml` com versão semântica de API e declaração explícita de capacidades (`requires` / `optional`), rodando **uma VM por plugin**.

---

## 6. Hot reload seguro com estado

Fluxo de `vm.reload(&mut game, &new_module)`:

1. **Compilação e verificação atômica:** se falhar, a versão antiga continua intacta e o erro de diagnóstico é retornado.
2. **Estabilidade de slots + `@migrate`:** durante a sessão de desenvolvimento, campos de `state {}` e `@export struct` com mesmo nome e tipo mantêm seus slots. Novos campos recebem o valor padrão; incompatibilidades acionam `@migrate(from: N) fn migrate(old: any) -> State` ou resetam o campo com aviso.
3. **Invalidação segura de handles no host:** `ScriptFn` / `ScriptMethod` / `ScriptCoro` carregam `(module_id, export_id, sig_hash)`. Se a assinatura ou efeito (`fn` ↔ `coro`) mudar, o próximo uso retorna `Err(ScriptError::ReloadMismatch)` em vez de despachar errado.
4. **Corrotinas ativas (correção crítica da v0.1):**
   - Se a corrotina em andamento **não** acessa campos de `state` alterados/removidos, ela conclui normalmente no bytecode antigo (`Arc<CompiledModule>`).
   - Se o bytecode antigo referenciar um slot de `state` cujo tipo mudou ou foi removido, a corrotina é **encerrada de forma segura** (`Step::Aborted(AbortReason::ReloadIncompatible)`), eliminando qualquer risco de corrupção de ponteiro RC.

---

## 7. Sandboxing e limites

| Vetor | Defesa em Ferrule |
|---|---|
| **Acesso a APIs** | Capacidades estáticas: módulos não concedidos não existem em tempo de compilação |
| **Loop infinito (CPU)** | Fuel decrementado por bloco básico e por chamada ao host; `InterruptHandle` (`Send`) para watchdog externo |
| **Exaustão de memória (RAM)** | Alocador único `VmHeap` contabilizado em **todas** as alocações (listas, mapas, strings, `json::parse`, frames) |
| **Stack overflow no host** | VM *stackless* com `max_call_depth` + **`DropQueue` iterativo** na liberação de cadeias de `Rc` |
| **DoS no compilador** | Limite de tamanho do arquivo, profundidade de AST e fuel de inferência |
| **Bytecode corrompido** | Fontes de terceiros sempre entram como texto `.fe`; bytecode em cache passa pelo verificador estrutural |

**Modelo de ameaça:** protege contra scripts buggy ou maliciosos quanto a CPU, memória e acesso a APIs. Não mitiga side channels de microarquitetura (Spectre); para código hostil de altíssimo risco, a VM inteira compila para `wasm32`.

---

## 8. Determinismo e rollback netcode

Com `Engine::builder().deterministic(true)` ou `@deterministic`:

- `Map` e `Set` iteram em **ordem de inserção** sempre, e em modo determinístico usam seed de hash fixa + custo de fuel determinístico.
- Funções transcendentais usam `libm` em software; JIT roda sem FMA; conversões `f64 <-> f32` seguem IEEE 754 estrito.
- Funções do host marcadas `#[nondeterministic]` (ex.: relógio de parede, IO) geram **erro de compilação** dentro de módulos `@deterministic`.
- **`vm.snapshot()` e `vm.restore(&snap)`:**
  - Para `state {}`, instâncias `@export struct`, listas, mapas e `Task`s em andamento, o snapshot é **O(1)** (cópia de cabeçalho + `inc_rc`, pois o COW garante imutabilidade histórica).
  - Para `class` e `UpvalueCell` (únicos tipos mutáveis compartilhados), um **UndoLog por época** (`write-barrier` ativa apenas quando `snapshots_active > 0`) registra o estado anterior à primeira mutação da época. Custo **zero** quando nenhum snapshot está ativo, e rollback **100% exato** mesmo quando há `class` ou closures mutáveis.

---

## 9. Metas de desempenho (guiadas por benchmark)

| Métrica | Alvo | Por que é alcançável na v2 |
|---|---|---|
| `fib(30)` / `nbody` no interpretador | **≤ 1,5× Lua 5.4** | slots `prim` 64-bit sem tag, pilha contígua, zero drop loop, superinstruções |
| `binary-trees` | **≤ 1,3× Lua 5.4** | alocação em `VmHeap` sem GC pauses, RC não-atômico, Perceus in-place |
| JIT em código numérico (`!may_yield`) | **0,3–0,6× Lua 5.4** | slots 64-bit já batem com registradores nativos do Cranelift |
| Chamada `vm.call` com args `value`/`handle` | **< 40 ns**, 0 alocs | escrita direta nos primeiros slots `prim` do frame |
| Compilação | **> 200 mil linhas/s** | parser direto e checagem modular |
| Instância `@export struct` adicional na mesma VM | **~64–256 bytes** | 10.000 entidades na mesma VM ocupam poucos MB |
| VM vazia isolada (para plugins) | **< 32 KiB** | pilha cresce sob demanda |

Medição contínua desde a Fase 0 integrando Ferrule ao [script-bench-rs](https://github.com/khvzak/script-bench-rs) contra Lua 5.4, Luau, Rhai, Rune e Roto.

---

## 10. Roadmap enxuto e faseado

**Fase 0 — Spike de risco (2–3 semanas, foco total em performance e API)**
- Parser AST simples + type checker mínimo (`int`, `float`, `bool`, `Vec3`, `struct`, `if/while`, `fn`).
- VM de slots 64-bit `prim | rc` em pilha contígua + verificador básico + macro `#[ferrule::module]` mínima.
- **Critério de saída (go/no-go):** `fib(30)` e `nbody` a **≤ 2× Lua 5.4** e chamada Rust→Script **< 80 ns** em Rust estável. Se não bater, ajustar o loop de dispatch e layout antes de prosseguir.

**Fase 1 — Núcleo v1 utilizável**
- Sistema de tipos completo (`enum`, `match`, `T?`, `Result`, closures com `UpvalueCell`, genéricos por *layout-shape*, `trait` + `dyn Trait`).
- Semântica COW completa (`[T]`, `Map`, `Set`, `string` com Perceus + l-value paths) e `DropQueue` iterativo.
- Os 4 modos de interop (`value`, `data`, `handle`, `resource`), `vm.call` / `CallCtx` reentrante, `VmHeap` + fuel + `InterruptHandle`.
- **Validação real:** portar comportamento de inimigos num jogo pequeno (Bevy ou macroquad) e num sistema de plugins simples.

**Fase 2 — Diferenciais e DX**
- Corrotinas *stackless*, inferência `may_yield`, `pub coro fn`, `Suspend<Yield, Resume>`, `resume_with`.
- `@export struct` por entidade + `state {}` + hot reload seguro com `@migrate`.
- Geração de `.fei` (`ferrule-bindgen`), LSP básico (diagnósticos, hover, autocompletar via `.fei`), `ferrule test` e `ferrule fmt`.

**Fase 3 — Escala, determinismo e ferramentas avançadas (v1.5 / v2)**
- Modo determinístico (`libm`) + `vm.snapshot()`/`restore()` com `UndoLog` para rollback netcode.
- `class` + `weak` + detector de ciclos (opt-in caso não seja necessário antes).
- Cranelift JIT para funções `!may_yield` + testes diferenciais + `cargo-fuzz` contínuo.
- DAP (depurador) e AOT → Rust (`--emit-rust`).

---

## 11. Riscos residuais e decisões abertas

1. **Dispatch em Rust estável (`loop { match }` vs tail-call dispatch):** sem `explicit_tail_calls`, o `loop { match }` pode ficar 1,5–2× atrás do `computed goto` do Lua 5.4 em `fib`. A Fase 0 precisa testar também *tail-call function-pointer dispatch* em Rust estável (com fallback para `loop { match }` + superinstruções se o compilador não otimizar em algum alvo).
2. **Tráfego de RC em código com muitas strings/listas:** a elisão de RC por análise de *borrow* no IR reduz bastante, mas precisa ser medida no `binary-trees` da Fase 1.
3. **Ergonomia de `var` explícito no call site (`foo(var x)`):** evita mutações surpresa, mas se parecer verboso em excesso na validação com usuários reais, pode ser testado frente a um lint de IDE em vez de exigência sintática.
4. **Quando `class` realmente precisa existir:** com `@export struct` + `#[script(handle)]` + `state {}`, 95% dos scripts nunca precisam de `class`. Adiar `class` e ciclos para a Fase 3 simplifica drasticamente a v1 sem prejudicar os casos principais.

---

## 12. Síntese das decisões da v2

| Decisão | Escolha v2 | Por que mudou / permaneceu |
|---|---|---|
| Tipagem | estática + inferência local + `float` único | elimina conflito `f32`/`f64`, valida fronteira no load |
| Valores na VM | slots 64-bit `prim \| rc` + shape-monomorph | `Vec4`/`Quat` e `Option` sem alocação; `fib` rápido |
| Memória | valor + COW + `DropQueue` iterativo | zero pausas, sem stack overflow no `Drop` |
| Entidades vs Plugins | `@export struct` na mesma VM; 1 VM por plugin | milhares de entidades cabem em MB, não centenas de MB |
| Ownership Rust | `&mut Vm` explícito + `CallCtx` reentrante | zero `RefCell`, zero panic em callbacks |
| Fronteira host | `value` / `data` / `handle` (`Copy`) / `resource` (`drop_queue`) | distingue ID de ECS de recurso com ciclo de vida |
| Corrotinas & JIT | efeito `may_yield` inferido; JIT só `!may_yield` | zero coloração viral interna e JIT compatível com corrotinas |
| Hot reload | slot estável + abort limpo de corrotina incompatível | zero corrupção de memória entre versões |
| Rollback | COW O(1) + `UndoLog` de época para `class`/closures | funciona com custo zero fora de snapshots |
