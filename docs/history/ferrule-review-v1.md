# Review crítico da proposta Ferrule v0.1 (experimentos mentais)

> Objeto da revisão: [ferrule-proposta.md](file:///Users/diogoleite/.t3/scratch/2026-12-02-eu-queria-pensar-em-uma-0ee118b3/ferrule-proposta.md)
> Método: 10 experimentos mentais de uso real, implementação da VM, concorrência/borrow em Rust, segurança e desempenho, tentando **quebrar** a proposta v0.1 antes de escrever uma única linha de código.

---

## Veredito resumido

A direção macro da v0.1 (tipagem estática local + valor/COW com RC + VM *stackless* + contexto emprestado por chamada) continua sólida e ocupa um vazio real entre Rhai, Roto, Piccolo e Luau.

Porém, **a v0.1 falha em vários testes de consistência interna** quando levada do papel para a implementação:
- Há **contradições diretas** entre layout de `Value`, `Vec4`/`Quat`, e genéricos sem monomorfização.
- Há **bugs nos próprios exemplos** da proposta (`f32` vs `float`, `?` em função `-> ()`, `state` global vs múltiplas entidades).
- Há **armadilhas clássicas de Rust e VMs** não resolvidas: `RefCell` panic em reentrância, corrupção de memória em hot reload com corrotinas vivas, crash de stack overflow no `Drop` recursivo de `Rc`, conflito entre Cranelift JIT e corrotinas *stackless*, e quebra de `snapshot()` por `class` e closures.
- O **escopo de v1** está claramente inflado para um projeto realista.

Abaixo estão os 10 experimentos mentais e o que cada um expôs.

---

## Experimento 1: O caso das 500 entidades (`state {}` vs instância por entidade)

**Cenário:** Um jogo carrega `enemy.fe` e tem 500 goblins ativos ao mesmo tempo.

**O que quebra na v0.1:**
1. O exemplo `enemy.fe` (§3.1) declara `state { var kills: int = 0 }` (estado único do módulo) ao lado de `pub fn on_update(self: Entity, ...)`, que recebe a entidade por parâmetro. Onde ficaria o `alert_level` individual de cada um dos 500 goblins?
   - Se `state {}` for compartilhado por todos os goblins na mesma VM, todos os 500 dividem as mesmas variáveis globais.
   - Se a resposta for "instancie 500 VMs" (sugerida em §10: *"milhares de VMs para plugins e entidades são viáveis"*), a conta não fecha: `500 × 64 KiB = 32 MiB` só de overhead vazio, além de 500 cópias de estado global e impossibilidade de compartilhar estado de nível/equipe entre scripts na mesma VM.
2. Além disso, `on_update(self: Entity, ...)` usa `self` como nome de parâmetro de uma função livre, o que colide com `self` implícito dentro de blocos `impl`.

**Severidade:** Crítica (modelo de uso principal em jogos).

**Direção de correção:** Separar explicitamente **estado singleton de módulo/VM (`state {}`)** de **instâncias por entidade (`@export struct` / `Instance` / componente no host)**, permitindo que uma única VM hospede milhares de instâncias leves de script, reservando "uma VM por unidade" para isolamento de plugins.

---

## Experimento 2: Matemática de layout de `Value` (16 bytes) vs `Vec4`/`Quat` vs Generics

**Cenário:** Implementar `enum Value` (§4.2) em Rust e compilar código com `Quat`, `Option<int>` e `fn first<T>(xs: [T]) -> T?`.

**O que quebra na v0.1:**
1. **SSO de 14 bytes dentro de `enum Value` de 16 bytes:** Em Rust seguro, um `enum` com variantes `Int(i64)` (alinhamento 8), `Vec3([f32; 3])` (alinhamento 4, 12 bytes) e `Str([u8; 14])` não consegue empacotar uma string inline de 14 bytes + tamanho + discriminante em 16 bytes sem `unsafe` manual em nível de bits.
2. **`Vec4`, `Quat` e `Color` não cabem:** Cada um tem 4 × `f32` = **16 bytes**. Numa `Value` de 16 bytes com tag, `Vec3` (12 bytes) entra inline sem alocação, mas `Quat` e `Vec4` estouram e passariam a alocar `Rc<[f32; 4]>` no heap em cada multiplicação de rotação! Isso é um abismo de performance invisível em jogos 3D.
3. **`Option<T>` alocando no heap:** Se `enum` normal aloca `Rc<EnumObj>`, retornar `self.nearest_player()?` a cada frame para 1.000 inimigos aloca no heap 60.000 vezes por segundo, a menos que `Option` tenha representação especial.
4. **Contradição da "v2 com registradores sem tag de 8 bytes" + "generics sem monomorfização":** Se os registradores têm 8 bytes sem tag e `first<T>` tem uma única versão de bytecode, como `first<T>` move um `Vec3` (12 bytes = 2 registradores), um `int` (8 bytes = 1 registrador) e um `Quat` (16 bytes = 2 registradores) com o mesmo bytecode? Não dá, sem boxing ou monomorfização!

**Severidade:** Crítica (arquitetura central da VM).

**Direção de correção:** Abandonar `enum Value` de 16 bytes e adotar **desde a Fase 0/v1** registradores de **slots uniformes de 64 bits não-tagueados**, particionados por função em **faixa primitiva (`0..prim_end`)** e **faixa de ponteiros RC (`prim_end..rc_end`)**, combinados com **monomorfização leve por forma de layout (layout-shape)** para genéricos. Assim:
- `int` (i64) e `float` (f64) = 1 slot cada, zero tag/boxing.
- `Vec2`, `Vec3`, `Vec4`, `Quat`, `Color` e structs `#[script(value)]` pequenos = 1 a 2 slots consecutivos na faixa primitiva, **zero alocação de heap**.
- `Option<T>` = niche de ponteiro nulo para RC/handles, ou `(flag, T)` em registradores para primitivos, **zero alocação de heap**.
- Funções puramente numéricas (`fib`, `nbody`, física) têm `prim_end == rc_end`: **zero inicialização de registradores, zero loops de `drop` no retorno**.

---

## Experimento 3: Armadilha do `f32` vs `float` nos próprios exemplos

**Cenário:** Compilar literalmente os códigos das seções §3.1 e §5.3.

**O que quebra na v0.1:**
1. Em `enemy.fe` (§3.1): `dt: float` (`f64`), `Config { speed: float }`, `Vec3(0, i as float * 0.5, 0)`.
2. Em Rust (§5.3): `ScriptFn<(Entity, f32, Config), ()>`, `Config { speed: f32 }`.
3. Em §3.3: `Vec3` é `[f32; 3]`, e §3.3 diz *"não há conversões implícitas entre tipos numéricos"*.
   Resultado: **nem o exemplo principal da proposta compila!** `i as float * 0.5` produz `f64`, que não entra em `Vec3` (`f32`); `dt: float` não bate com `ScriptFn<(Entity, f32, ...)>`.
4. Também há erro em `let target = self.nearest_player()?` dentro de `on_update(...) -> ()`: `?` em `Option` não pode retornar `()` silenciosamente sem quebrar a semântica de `?` (o próprio §3.5 escreve `?? return Err(...)` em vez disso). E `?` convertendo `Option` em `Result<_, string>` inventaria uma mensagem de erro mágica do nada.

**Severidade:** Alta (ergonomia e consistência da linguagem).

**Direção de correção:**
- A linguagem tem **um único tipo de ponto flutuante ergonômico: `float` (`f64`)** (como Luau e GDScript).
- `Vec2/3/4/Quat/Color` armazenam `f32` internamente para compatibilidade 1:1 com `glam`/GPU e compactação, mas sua API em script aceita e expõe `float` (conversão IEEE `f64 <-> f32` determinística).
- Na fronteira Rust (`#[derive(Script)]` / `#[ferrule::module]`), `f64` mapeia 1:1 para `float`, e `f32` pode usar conversão checked/narrowing explícita ou automática documentada (e `i32`/`u32`/`usize` mapeiam para `int` com checagem de faixa na fronteira).
- `?` nunca silencia em `-> ()`; usa-se `?? return` (divergente) e `.ok_or("...")?` para `Option -> Result`.

---

## Experimento 4: Reentrância, borrow de `Engine`/`Vm` e o `RefCell` escondido

**Cenário:** Em Rust (§5.3), o usuário faz:
```rust
let on_update: ScriptFn<(Entity, ...), ()> = enemy.get("on_update")?;
on_update.call(&mut game, args)?;
```
E durante `on_update`, o script chama `game::emit_event("hit")`, que no Rust precisa disparar outro callback `on_hit` em outro script (ou no mesmo).

**O que quebra na v0.1:**
1. `on_update.call(&mut game, args)` **não recebe `&mut engine` nem `&mut vm`!** Isso significa que `ScriptFn` escondia um `Rc<RefCell<Vm>>` por dentro.
2. Quando `game::emit_event` tenta chamar outro script na mesma VM, `RefCell::borrow_mut()` **dá `panic` em runtime** — violando o invariante #1 de Ferrule (*"nunca há `panic` no host"*).
3. Se `Game` tentar guardar `Engine` dentro de si mesmo (`game.engine`), `game.engine.call(&mut game)` nem compila em Rust por duplo borrow.

**Severidade:** Crítica (segurança e ergonomia da API Rust).

**Direção de correção:**
- `ScriptFn<A, R>` passa a ser um **handle leve e imutável de função compilada** (não possui a VM).
- A execução acontece explicitamente sobre `&mut Vm` (ou `&mut Instance`): `vm.call(&mut game, &on_update, args)`.
- Funções do host que precisam chamar scripts de volta (reentrância) recebem `ctx: &mut CallCtx<Game>` (opt-in; funções simples continuam recebendo `ctx: &mut Game`), permitindo `ctx.call(&on_hit, ...)` no mesmo stack de frames da VM sem `RefCell`.

---

## Experimento 5: `Handle` opaco — ID fraco (`Entity`) vs Recurso próprio (`Texture`/`Socket`)

**Cenário:** O script faz `let a = player; let b = player` com `#[script(handle)] struct Entity(hecs::Entity)` (que **não** implementa `Clone`), ou segura um `Socket` aberto em `class` ou `state`.

**O que quebra na v0.1:**
1. Se `Entity` não é `Clone`, como `let b = a` funciona? Na v0.1 tudo vira `Rc<Box>` no heap, fazendo `hecs::Entity` (8 bytes `Copy`) alocar no heap, além de duas chamadas `nearest_player()` retornando a mesma `Entity` criarem dois `Rc` diferentes (quebrando `==` por identidade de ponteiro se não houver tabela de internamento ou `PartialEq`!).
2. A v0.1 afirma que *"o `drop` de um handle acontece exatamente quando o último script solta a referência, o que importa para recursos (texturas, sockets)"*. Mas se o script sofre um **trap de fuel** e a VM é descartada fora de `call(&mut game, ...)`, ou durante `vm.drop()`, `&mut Game` **nem está em escopo** para fechar o recurso no host!

**Severidade:** Alta.

**Direção de correção:** Distinguir dois tipos explícitos de handle:
1. `#[script(handle)]` para **IDs `Copy + Eq`** (como `Entity`, `AssetId`): armazenados **inline em 1 slot primitivo** (zero alocação de heap, sem `Rc`, comparação `==` nativa, validados por geração no host).
2. `#[script(resource)]` para **recursos com ciclo de vida**: ou usam `Arc`/drop Rust padrão (`Send`), ou registram o `ResourceId` numa **fila de liberação (`drop_queue`)** drenada pelo host com `&mut Game` ao fim de cada chamada/tick.

---

## Experimento 6: Mutações em l-values aninhados (`grid[0].push(99)`) e `var self`

**Cenário:**
```rust
var grid = [[1, 2], [3, 4]]
var copy = grid
copy[0].push(99)
```
E também: `impl Plugin for MyPlugin { fn on_load(...) }` tentando guardar estado na struct do plugin.

**O que quebra na v0.1:**
1. **Falta sintaxe de mutabilidade em métodos e parâmetros (`var self` / `var param`).** A v0.1 removeu `mut` e criou `let`/`var`, mas não disse como `push` declara que muta o receptor nem como `let a = [1]; a.push(2)` é rejeitado pelo type checker.
2. **Armadilha clássica de COW em cadeias:** Se `copy[0].push(99)` compilar como `tmp = copy[0]; tmp.push(99)`, a mutação ocorre em `tmp` (que é clonado pois `rc == 2`) e **nunca é escrita de volta em `copy[0]`**! `copy` continua `[[1, 2], [3, 4]]`!
3. Em `impl Plugin for MyPlugin` (§3.3), `on_load` não recebe `self`, tornando impossível o plugin guardar estado próprio dentro da struct `MyPlugin`.

**Severidade:** Alta (correção semântica de COW).

**Direção de correção:**
- Adotar `var self` em métodos mutantes (`fn push(var self, item: T)`) e `var` explícito em parâmetros `inout` tanto na assinatura quanto no call site (`apply_damage(var stats, 10)`). Chamar método `var self` em um `let` é erro de compilação.
- O compilador abaixa mutações encadeadas (`copy[0].push(99)`, `player.inv.items.push(x)`) para **caminhos de l-value COW** (garantindo `rc == 1` de fora para dentro antes de mutar na ponta, e avaliando os argumentos *antes* de abrir o caminho mutável, evitando aliasing).

---

## Experimento 7: Corrotinas vivas + Hot Reload + `Suspend<T>` + `wait_until`

**Cenário:** `boss_intro` suspende em `wait(2.0)`, o usuário edita `state {}` mudando o tipo de `boss_phase` de `int` para `string`, faz hot reload, e 2 segundos depois `boss_intro` acorda. Também: `ui::choose(["Comprar", "Sair"])` retorna `int` após suspender.

**O que quebra na v0.1:**
1. **Corrupção de memória / tipo no hot reload:** O bytecode antigo de `boss_intro` gravava `int` no slot 0 de `state`. Após o reload, o slot 0 pode ter mudado de campo ou virado um ponteiro `string` (RC)! Se o bytecode antigo escrever `int(2)` num slot de ponteiro RC, a VM **dá segfault no `drop`**!
2. **`Task::resume(&mut game)` sem valor de retorno:** Em §3.6, `let choice = ui::choose(...)` recebe um `int` da UI do host, mas §5.3 só tinha `task.resume(&mut game)`, sem `resume_with(value)` tipado!
3. **`wait_until(|| player.pressed("confirm"))`:** Passar uma closure de script para uma função suspensora em Rust exige reentrância suspensível através da fronteira FFI! Quando implementado como função Ferrule sobre um primitivo `yield_frame()` (`while !pred() { yield_frame() }`), o problema desaparece.
4. **Silêncio em `on_update.call()` se houver `wait()`:** Sem efeito rastreado, um designer que escrever `wait(1.0)` dentro de `on_update` só descobre o erro no frame em runtime.

**Severidade:** Crítica (segurança de memória e corretude da API).

**Direção de correção:**
- **Inferência local de efeito `may_yield`:** Funções privadas inferem `may_yield` automaticamente (sem coloração viral!). Funções `pub` que suspendem são marcadas explicitamente (`pub coro fn` ou inferidas e verificadas em `get_fn` vs `get_coro` no load!). `enemy.get_fn("on_update")` rejeita **no carregamento** qualquer função que possa suspender.
- **Hot reload seguro:** Durante a sessão de desenvolvimento, slots de `state` mantêm estabilidade de índice enquanto seus tipos forem idênticos; se um campo usado sofrer mudança de tipo/remoção, corrotinas ativas da versão antiga são **abortadas com `Trap::CancelledByReload`** em vez de acessar slots incompatíveis.
- **`Task<Yield, R>` tipada** com `task.resume(&mut game)` e `task.resume_with(&mut game, resume_value)` (ou `SuspendToken<ResumeTy>` verificado no `resume`).

---

## Experimento 8: JIT Cranelift vs Corrotinas *Stackless* vs Fuel e Determinismo

**Cenário:** O JIT compila uma função `@hot` que chama outra função que faz `wait(1.0)`.

**O que quebra na v0.1:**
- O JIT usa a pilha nativa da CPU (x64/arm64), enquanto corrotinas e `snapshot()` dependem de frames *stackless* no heap (`Vec<Frame>`). Se código nativo JIT chamar uma função que suspende, **não é possível suspender a pilha nativa da CPU** sem um maquinário completo de OSR/deoptimization!

**Severidade:** Alta (incompatibilidade arquitetural entre JIT e corrotinas).

**Direção de correção:** Aproveitar a inferência de efeito **`!may_yield`**: **apenas funções garantidamente não-suspensoras (`!may_yield`) são elegíveis para o JIT**. Funções que podem suspender executam exclusivamente no interpretador *stackless*. O JIT passa um ponteiro para `VmState` (incluindo `fuel` restante) e checa `fuel` nos back-edges/entradas de função, mantendo traps e resultados bit-a-bit idênticos ao interpretador.

---

## Experimento 9: Segurança e DoS (`Rc` drop recursivo, alocador, `Snapshot` + `class`)

**Cenário:** Um plugin malicioso (ou bugado) cria uma lista encadeada de 1.000.000 de objetos `class Node { next: Node? }`, ou chama `json::parse` com 50 MiB de JSON aninhado, ou usa `class` junto com `vm.snapshot()` para rollback netcode.

**O que quebra na v0.1:**
1. **Stack overflow no host ao dropar cadeia de `Rc`:** Soltar a cabeça de 1.000.000 nós `Rc` dispara 1.000.000 de chamadas recursivas de `Drop::drop` na pilha do Rust e **derruba o processo do host com SIGSEGV/stack overflow**.
2. **`json::parse` e strings fora do alocador da VM:** Se a stdlib alocar com `std::vec::Vec`/`String` antes de registrar na VM, o script passa do limite `heap_bytes` antes de qualquer trap.
3. **`vm.snapshot()` quebrado por `class` e `UpvalueCell`:** `class` tem mutação compartilhada; se o snapshot apenas incrementar RCs, frames futuros mutarão os objetos `class` dentro do snapshot antigo, corrompendo o rollback!
4. **Ciclos sem `class`:** Closures que capturam `var` por referência (`UpvalueCell`) também podem criar ciclos (`var f = || {}; f = || f()`), algo não citado na v0.1.

**Severidade:** Crítica (segurança do sandbox e corretude do rollback).

**Direção de correção:**
- **Drop iterativo via worklist (`drop_queue`):** Nunca usar `Drop` recursivo para objetos da VM; ao zerar o RC, empilhar filhos RC num vetor iterativo no heap da VM.
- **Alocador único contabilizado (`VmHeap`):** Toda alocação (incluindo parser JSON, buffers temporários e pilha de frames) passa pelo `VmHeap` e respeita `heap_bytes` e profundidade máxima antes de alocar.
- **Undo-log por época para `class` e `UpvalueCell`:** Quando `snapshots_active > 0`, uma pequena write-barrier grava o valor antigo antes da primeira mutação naquela época; assim `snapshot()` continua O(1) para valores COW e **100% correto** para `class` e closures.

---

## Experimento 10: Desempenho de `fib(30)` (`≤ 1.5× Lua 5.4`) e Escopo de Entrega

**Cenário:** Medir a Fase 0 com `fib(30)` e avaliar o cronograma de entrega.

**O que quebra na v0.1:**
1. **`loop { match op }` em Rust estável vs Lua 5.4 em C (`computed goto`):** Em Rust estável, sem `explicit_tail_calls`, um `loop { match }` comum sofre mais misprediction de branch que o computed goto do Lua 5.4. Alocar um `Vec<Value>` por chamada em `fib(30)` (~2,7 milhões de chamadas) deixaria o interpretador **4×–8× mais lento que Lua 5.4**, não 1,5×.
   - A correção da **pilha contígua única de registradores** + **segregação `prim | rc`** (zero drop loop em `fib`) + **superinstruções** (`CMP_LT_JMP`, `ADD_INT_IMM`, `CALL_TAIL`/tail-call loop) é o que torna `≤ 1,5×–2× Lua 5.4` realista em Rust estável.
2. **Escopo inflado:** `rowan` + `salsa` + LSP + DAP + Cranelift JIT + AOT Rust + coletor de ciclos incremental + profiler Tracy + VS Code/Zed tudo misturado na narrativa de "v1" paralisa a execução.

**Severidade:** Alta (viabilidade do projeto).

**Direção de correção:** Cortar agressivamente o escopo por marcos:
- **Fase 0 (2–3 semanas):** Parser simples + checker mínimo + VM contígua de slots 64-bit segregados + `#[ferrule::module]` + benchmark contra Lua 5.4/Rhai. Sem `rowan`, sem `salsa`, sem LSP.
- **v1 (MVP entregável):** Linguagem completa (sem `class` se precisar cortar, ou com `class` sem coletor de ciclos automático — só `weak` + detector em debug), COW + drop iterativo, corrotinas + `Suspend`, hot reload seguro, sandbox completo, `.fei` bindgen e LSP básico.
- **v1.5 / v2:** Determinismo + `snapshot()`/`restore()`, formatador, Cranelift JIT (`!may_yield`), coletor de ciclos opt-in, DAP e AOT → Rust.

---

## Matriz de mudanças para a v2

| Problema encontrado na v1 | Solução adotada na v2 |
|---|---|
| `state {}` único vs múltiplas entidades | `state {}` (singleton da VM) + `@export struct` / instâncias por entidade na mesma VM |
| `Value` 16B vs `Quat`/generics/alloc em `Option` | Slots 64-bit não-tagueados (`prim \| rc`) + monomorfização por shape + `Option` sem alocação |
| Conflito `float` vs `f32` vs `Vec3` | `float` (`f64`) único na superfície; `Vec*`/`Quat` compactos em `f32` com API `float` |
| `ScriptFn` com `RefCell` oculto (panic reentrante) | `vm.call(&mut game, &fn_handle, args)` explícito + `CallCtx` para reentrância segura |
| `Handle` único confunde ID `Copy` e recurso | `#[script(handle)]` (inline `Copy+Eq`) vs `#[script(resource)]` (`drop_queue` com `&mut Game`) |
| Falta `var self` e COW falha em `grid[0].push(x)` | `var self`, `var` explícito no call site e instruções de caminho de l-value COW |
| Corrotina corrompe `state` no reload / sem `resume_with` | Efeito inferido `may_yield`, abort limpo em reload incompatível e `Task::resume_with` |
| JIT incompatível com suspensão *stackless* | JIT restrito a funções `!may_yield`; funções que suspendem ficam no interpretador |
| Stack overflow no `Drop` de `Rc` e `snapshot` furado por `class` | Drop iterativo via worklist + write-barrier/undo-log de época para `class`/`UpvalueCell` |
| Escopo de 5 anos em v1 | Separação estrita entre Fase 0, Núcleo v1, v1.5 e v2 |
