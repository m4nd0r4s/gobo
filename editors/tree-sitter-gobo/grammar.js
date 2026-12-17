/**
 * Tree-sitter grammar for Gobo.
 *
 * The reference is crates/gobo-syntax (lexer.rs + parser.rs). Two things in Gobo cannot be
 * written as a context-free grammar over plain tokens, and both are handled by src/scanner.c:
 *
 *  - Statements end at a newline: an infix or postfix operator on the *next* line does not
 *    continue the expression. When a statement is followed by a newline and then a character that
 *    could continue an expression (`-x`, `(a, b)`, `[1]`, `.f`, `and`, ...), the scanner emits the
 *    zero-width external token `_stmt_end` before it, which the statement rules accept.
 *  - Contextual words (`behaviour`, `component`, `coro`, `race`, `query<..>`, `x.get<C>()`, ...)
 *    are ordinary identifiers everywhere else, so the scanner turns them into keywords only when
 *    the same look-ahead the real parser uses says they are keywords here.
 *
 * Conditions of `if`/`while`/`for`/`match` do not allow struct literals (`if a < B { .. }`), so
 * the expression rules exist twice: `_expression` and `_expression_ns` ("no struct").
 */

/* eslint-disable no-undef */

const PREC = {
  closure: 0,
  or: 1,
  and: 3,
  not: 4,
  compare: 5,
  coalesce: 7,
  add: 9,
  mul: 11,
  neg: 13,
  cast: 15,
  postfix: 17,
};

const KEYWORDS = [
  'fn', 'let', 'var', 'if', 'else', 'while', 'return', 'struct', 'for', 'in', 'export',
  'data', 'validate', 'enum', 'match', 'trait', 'impl', 'use', 'loop', 'break', 'continue',
  'true', 'false', 'as', 'and', 'or', 'not',
];

function commaSep(rule) {
  return optional(commaSep1(rule));
}

function commaSep1(rule) {
  return seq(rule, repeat(seq(',', rule)), optional(','));
}

/** The expression rules of one mode: '' (struct literals allowed) or '_ns' (not allowed). */
function expressionRules(sfx) {
  const full = sfx === '';
  // reference to a rule that exists once per mode, under the same node name
  const R = ($, name) => (full ? $[name] : alias($[`_${name}${sfx}`], $[name]));
  const E = ($) => $[`_expression${sfx}`];
  const rules = {};
  const def = (name, fn) => {
    rules[full ? name : `_${name}${sfx}`] = fn;
  };

  rules[`_expression${sfx}`] = ($) =>
    choice(
      R($, 'binary_expression'),
      R($, 'unary_expression'),
      R($, 'cast_expression'),
      R($, 'call_expression'),
      R($, 'field_expression'),
      R($, 'index_expression'),
      R($, 'try_expression'),
      R($, 'generic_access_expression'),
      $._primary_expression,
      ...(full
        ? [$.struct_literal, $.block, $.map_expression, $.concurrent_expression, $.wait_until_expression, $._path]
        : [$._path]),
    );

  def('binary_expression', ($) =>
    choice(
      prec.left(PREC.or, seq(field('left', E($)), field('operator', 'or'), field('right', E($)))),
      prec.left(PREC.and, seq(field('left', E($)), field('operator', 'and'), field('right', E($)))),
      prec.left(
        PREC.compare,
        seq(field('left', E($)), field('operator', choice('==', '!=', '<', '<=', '>', '>=')), field('right', E($))),
      ),
      prec.right(PREC.coalesce, seq(field('left', E($)), field('operator', '??'), field('right', E($)))),
      prec.left(PREC.add, seq(field('left', E($)), field('operator', choice('+', '-')), field('right', E($)))),
      prec.left(
        PREC.mul,
        seq(field('left', E($)), field('operator', choice('*', '/', '%')), field('right', E($))),
      ),
    ),
  );

  def('unary_expression', ($) =>
    choice(
      prec(PREC.neg, seq(field('operator', '-'), field('operand', E($)))),
      prec(PREC.not, seq(field('operator', 'not'), field('operand', E($)))),
    ),
  );

  def('cast_expression', ($) =>
    prec.left(PREC.cast, seq(field('value', E($)), 'as', field('type', $._type))),
  );

  def('call_expression', ($) =>
    prec.left(PREC.postfix, seq(field('function', E($)), field('arguments', $.arguments))),
  );

  def('field_expression', ($) =>
    prec.left(
      PREC.postfix,
      seq(field('value', E($)), '.', field('field', choice($.identifier, $.field_index))),
    ),
  );

  def('index_expression', ($) =>
    prec.left(
      PREC.postfix,
      seq(
        field('value', E($)),
        '[',
        field('index', choice($._expression, $.range_expression)),
        ']',
      ),
    ),
  );

  def('try_expression', ($) => prec.left(PREC.postfix, seq(E($), '?')));

  // `e.get<C>()`, `e.has<mut C>()`, `e.remove<C>()`
  def('generic_access_expression', ($) =>
    prec.left(
      PREC.postfix,
      seq(
        field('value', E($)),
        '.',
        alias($._kw_member, $.access_keyword),
        '<',
        optional('mut'),
        $._type,
        '>',
        '(',
        ')',
      ),
    ),
  );

  return rules;
}

module.exports = grammar({
  name: 'gobo',

  word: ($) => $.identifier,

  extras: ($) => [/\s/, $.comment, $.doc_comment],

  externals: ($) => [
    $._stmt_end,
    $._sl_brace,
    $._ret_value,
    $._kw_ecs,
    $._kw_behaviour,
    $._kw_coro,
    $._kw_system,
    $._kw_test,
    $._kw_on,
    $._kw_module,
    $._kw_concurrent,
    $._kw_wait_until,
    $._kw_query,
    $._kw_access,
    $._kw_member,
    $._error_sentinel,
  ],

  rules: {
    source_file: ($) => repeat($._item),

    // ---- items -----------------------------------------------------------------------------

    _item: ($) => seq(repeat($.attribute), $._item_body),

    _item_body: ($) =>
      choice(
        $.function_definition,
        $.system_definition,
        $.struct_definition,
        $.data_definition,
        $.ecs_definition,
        $.behaviour_definition,
        $.validate_definition,
        $.enum_definition,
        $.trait_definition,
        $.impl_definition,
        $.use_declaration,
        $.use_asset_declaration,
        $.test_definition,
        $.module_declaration,
      ),

    // `@name`, `@name(arg, label: arg)`
    attribute: ($) =>
      seq('@', field('name', $._ident_like), optional(field('arguments', $.attribute_arguments))),

    attribute_arguments: ($) => seq('(', commaSep($.attribute_argument), ')'),

    attribute_argument: ($) =>
      seq(optional(seq(field('label', $.identifier), ':')), field('value', $._expression)),

    // a name may be a keyword too (`@data`, `@validate`)
    _ident_like: ($) => choice($.identifier, alias(choice(...KEYWORDS), $.keyword_name)),

    module_declaration: ($) => seq(alias($._kw_module, 'module'), field('name', $.identifier)),

    struct_definition: ($) => seq('struct', field('name', $.identifier), $.field_block),

    data_definition: ($) => seq('data', field('name', $.identifier), $.field_block),

    // `component Name { .. }`, `event`, `message`, `resource`
    ecs_definition: ($) =>
      seq(field('kind', alias($._kw_ecs, $.ecs_kind)), field('name', $.identifier), $.field_block),

    field_block: ($) => seq('{', repeat($._field_member), '}'),

    _field_member: ($) => seq(repeat($.attribute), $.field_definition),

    field_definition: ($) =>
      seq(
        optional(seq(choice('export', 'var'), repeat($.attribute))),
        field('name', $.identifier),
        ':',
        field('type', $._type),
        optional(field('default', $.default_value)),
        optional(','),
      ),

    default_value: ($) => seq('=', $._expression),

    // `behaviour Name requires A, B { fields, on hooks, fns }`
    behaviour_definition: ($) =>
      seq(
        alias($._kw_behaviour, 'behaviour'),
        field('name', $.identifier),
        optional($.requires_clause),
        $.behaviour_body,
      ),

    requires_clause: ($) => seq('requires', commaSep1($.identifier)),

    behaviour_body: ($) => seq('{', repeat($._behaviour_member), '}'),

    _behaviour_member: ($) =>
      seq(repeat($.attribute), choice($.function_definition, $.hook_definition, $.field_definition)),

    // `on update(var self, dt: float) { .. }`
    hook_definition: ($) =>
      seq(
        alias($._kw_on, 'on'),
        field('name', $.identifier),
        field('parameters', $.parameters),
        field('body', $.block),
      ),

    // `validate Type(self) -> [Problem] { .. }`
    validate_definition: ($) =>
      seq(
        'validate',
        field('type', $.identifier),
        '(',
        field('value', $.identifier),
        ')',
        optional($.return_type),
        field('body', $.block),
      ),

    enum_definition: ($) =>
      seq('enum', field('name', $.identifier), '{', repeat(seq(repeat($.attribute), $.variant)), '}'),

    variant: ($) =>
      seq(
        field('name', $.identifier),
        optional(choice($.variant_tuple, $.variant_struct)),
        optional(','),
      ),

    variant_tuple: ($) => seq('(', commaSep($.variant_tuple_field), ')'),

    variant_tuple_field: ($) => seq(optional(seq(field('name', $.identifier), ':')), field('type', $._type)),

    variant_struct: ($) =>
      seq('{', commaSep(seq(field('name', $.identifier), ':', field('type', $._type))), '}'),

    trait_definition: ($) =>
      seq('trait', field('name', $.identifier), '{', repeat(seq(repeat($.attribute), $.function_definition)), '}'),

    impl_definition: ($) =>
      seq(
        'impl',
        optional($.generic_parameters),
        field('type', $._type),
        optional(seq('for', field('for', $._type))),
        '{',
        repeat(seq(repeat($.attribute), $.function_definition)),
        '}',
      ),

    // `fn name<T: Bound>(params) -> ret { body }`, `coro fn name`, `coro name`;
    // a trait method or a host function (.goboi) has no body
    function_definition: ($) =>
      seq(
        choice('fn', seq(alias($._kw_coro, 'coro'), optional('fn'))),
        field('name', $.identifier),
        optional($.generic_parameters),
        field('parameters', $.parameters),
        optional($.return_type),
        optional(field('body', $.block)),
      ),

    // `system name(params) { .. }`
    system_definition: ($) =>
      seq(
        alias($._kw_system, 'system'),
        field('name', $.identifier),
        field('parameters', $.parameters),
        optional($.return_type),
        field('body', $.block),
      ),

    test_definition: ($) => seq(alias($._kw_test, 'test'), field('name', $.string), field('body', $.block)),

    generic_parameters: ($) => seq('<', commaSep1($.generic_parameter), '>'),

    generic_parameter: ($) =>
      seq(
        field('name', alias($.identifier, $.type_identifier)),
        optional(seq(':', alias($.identifier, $.type_identifier), repeat(seq('+', alias($.identifier, $.type_identifier))))),
      ),

    parameters: ($) => seq('(', commaSep($.parameter), ')'),

    parameter: ($) =>
      seq(optional('var'), field('name', $.identifier), optional(seq(':', field('type', $._type)))),

    return_type: ($) => seq('->', $._type),

    // `use a::b`, `use a::b::{c, @d}`, `use a::b::*`
    use_declaration: ($) =>
      seq(
        'use',
        $._use_segment,
        repeat(seq('::', $._use_segment)),
        optional(seq('::', choice('*', $.use_list))),
      ),

    _use_segment: ($) => choice($.identifier, $.attribute_name),

    attribute_name: ($) => seq('@', $._ident_like),

    use_list: ($) => seq('{', commaSep(choice($.identifier, $.attribute_name)), '}'),

    // `use asset "materials/crystal.mat.ron" as crystal`
    use_asset_declaration: ($) =>
      seq('use', alias($.identifier, $.asset_keyword), field('path', $.string), 'as', field('name', $.identifier)),

    // ---- types ------------------------------------------------------------------------------

    _type: ($) =>
      choice($.type_path, $.tuple_type, $.list_type, $.function_type, $.option_type),

    type_path: ($) =>
      prec.right(
        seq(
          alias($.identifier, $.type_identifier),
          repeat(seq('::', alias($.identifier, $.type_identifier))),
          optional($.type_arguments),
        ),
      ),

    type_arguments: ($) => seq('<', commaSep1($._type), '>'),

    tuple_type: ($) => seq('(', commaSep($._type), ')'),

    list_type: ($) => seq('[', $._type, ']'),

    function_type: ($) =>
      prec.right(seq('fn', '(', commaSep($._type), ')', optional(seq('->', $._type)))),

    option_type: ($) => prec.left(seq($._type, choice('?', '??'))),

    // ---- statements -------------------------------------------------------------------------

    block: ($) => seq('{', repeat($._statement), '}'),

    _statement: ($) => choice($.let_statement, $.expression_statement),

    let_statement: ($) =>
      seq(
        choice('let', 'var'),
        field('pattern', $._pattern),
        optional(seq(':', field('type', $._type))),
        '=',
        field('value', $._expression),
        optional(seq('else', field('alternative', $.block))),
        optional(';'),
        optional($._stmt_end),
      ),

    expression_statement: ($) =>
      seq(choice($._expression, $.assignment_expression), optional(';'), optional($._stmt_end)),

    assignment_expression: ($) =>
      prec.right(
        seq(
          field('left', $._expression),
            field('operator', choice('=', '+=', '-=', '*=', '/=', '?=')),
          field('right', $._expression),
        ),
      ),

    // ---- expressions ------------------------------------------------------------------------

    ...expressionRules(''),
    ...expressionRules('_ns'),

    _primary_expression: ($) =>
      choice(
        $.integer,
        $.float,
        $.color,
        $.boolean,
        $.string,
        $.parenthesized_expression,
        $.tuple_expression,
        $.unit_expression,
        $.list_expression,
        $.if_expression,
        $.while_expression,
        $.loop_expression,
        $.for_expression,
        $.match_expression,
        $.closure_expression,
        $.return_expression,
        $.break_expression,
        $.continue_expression,
        $.query_expression,
        $.access_expression,
      ),

    _path: ($) => choice($.identifier, $.scoped_identifier),

    scoped_identifier: ($) =>
      prec.left(seq(choice($.identifier, $.scoped_identifier), '::', $.identifier)),

    arguments: ($) => seq('(', commaSep($.argument), ')'),

    argument: ($) => seq(optional('var'), $._expression),

    parenthesized_expression: ($) =>
      seq('(', choice($._expression, $.range_expression), ')'),

    tuple_expression: ($) => seq('(', $._expression, ',', repeat(seq($._expression, optional(','))), ')'),

    unit_expression: (_) => seq('(', ')'),

    list_expression: ($) => seq('[', commaSep($._expression), ']'),

    // `xs[lo..hi]`, `(lo..=hi)`, `for i in 0..4`
    range_expression: ($) =>
      seq(field('start', $._expression), field('operator', choice('..', '..=')), field('end', $._expression)),

    range_expression_ns: ($) =>
      seq(field('start', $._expression_ns), field('operator', choice('..', '..=')), field('end', $._expression_ns)),

    // `Name { field: value, ..base }`
    struct_literal: ($) =>
      seq(field('type', $._path), $._sl_brace, '{', repeat(seq($.field_initializer, optional(','))), '}'),

    field_initializer: ($) =>
      choice(
        seq(field('name', $.identifier), ':', field('value', $._expression)),
        seq('..', field('base', $._expression)),
      ),

    // `{ "a": 1, Mode::Fast: 2 }`
    map_expression: ($) =>
      seq('{', $.map_entry, repeat(seq(optional(','), $.map_entry)), optional(','), '}'),

    map_entry: ($) => seq(field('key', $._expression), ':', field('value', $._expression)),

    // `race { .. }`, `all { .. }`
    concurrent_expression: ($) => seq(alias($._kw_concurrent, $.concurrent_keyword), $.block),

    wait_until_expression: ($) => seq(alias($._kw_wait_until, 'wait_until'), $.block),

    if_expression: ($) =>
      prec.right(
        seq(
          'if',
          field('condition', choice($.let_condition, $._expression_ns)),
          field('consequence', $.block),
          optional($.else_clause),
        ),
      ),

    else_clause: ($) => seq('else', choice($.if_expression, $.block)),

    let_condition: ($) => seq('let', field('pattern', $._pattern), '=', field('value', $._expression_ns)),

    while_expression: ($) =>
      seq('while', field('condition', choice($.let_condition, $._expression_ns)), field('body', $.block)),

    loop_expression: ($) => seq('loop', field('body', $.block)),

    // `for x in xs`, `for (k, v) in map`, `for (var hp, e) in query<..>`, `for i in 0..4`
    for_expression: ($) =>
      seq(
        'for',
        choice($.loop_variable, seq('(', commaSep1($.loop_variable), ')')),
        'in',
        field('iterable', choice($._expression_ns, alias($.range_expression_ns, $.range_expression))),
        field('body', $.block),
      ),

    loop_variable: ($) => seq(optional('var'), $.identifier),

    match_expression: ($) =>
      seq('match', field('value', $._expression_ns), '{', repeat($.match_arm), '}'),

    match_arm: ($) =>
      seq(
        field('pattern', $._pattern),
        optional($.match_guard),
        '=>',
        field('value', $._expression),
        optional(choice(',', $._stmt_end)),
      ),

    match_guard: ($) => seq('if', $._expression),

    // `|a, b: int| expr`, `|(a, b)| expr`, `|| expr`, `|x| -> T { .. }`
    closure_expression: ($) =>
      prec.right(
        PREC.closure,
        seq(
          choice(seq('|', commaSep($.closure_parameter), '|'), '||'),
          choice(seq($.return_type, $.block), field('body', $._expression)),
        ),
      ),

    closure_parameter: ($) =>
      seq(choice($.identifier, $.tuple_pattern), optional(seq(':', field('type', $._type)))),

    return_expression: ($) => prec.right(seq('return', optional(seq($._ret_value, $._expression)))),

    break_expression: (_) => 'break',

    continue_expression: (_) => 'continue',

    // `query<mut A, B, Option<C>>(with: X, without: (Y, Z))`, `removed<C>()`
    query_expression: ($) =>
      prec.right(
        seq(
          alias($._kw_query, $.query_keyword),
          '<',
          commaSep1($.query_item),
          '>',
          optional(seq('(', commaSep($.query_filter), ')')),
        ),
      ),

    query_item: ($) => seq(optional('mut'), $._type),

    query_filter: ($) =>
      seq(
        field('name', $.identifier),
        ':',
        $._type, // `without: (Y, Z)` is a tuple type
      ),

    // `res<mut Score>()`, `has_res<R>()`, `remove_res<R>()`, `despawn_all<C>()`
    access_expression: ($) =>
      seq(alias($._kw_access, $.access_keyword), '<', optional('mut'), $._type, '>', '(', ')'),

    // ---- patterns ---------------------------------------------------------------------------

    _pattern: ($) => choice($.or_pattern, $._pattern_atom),

    or_pattern: ($) => prec.left(seq($._pattern_atom, repeat1(seq('|', $._pattern_atom)))),

    _pattern_atom: ($) =>
      choice(
        $.identifier,
        $.scoped_identifier,
        $.variant_pattern,
        $.struct_pattern,
        $.literal_pattern,
        $.range_pattern,
        $.tuple_pattern,
      ),

    variant_pattern: ($) =>
      seq(field('name', $._path), '(', commaSep($._pattern), ')'),

    struct_pattern: ($) =>
      seq(field('name', $._path), '{', commaSep(choice($.field_pattern, '..')), '}'),

    field_pattern: ($) => seq(field('name', $.identifier), optional(seq(':', field('pattern', $._pattern)))),

    literal_pattern: ($) =>
      seq(optional('-'), choice($.integer, $.float, $.string, $.boolean)),

    range_pattern: ($) =>
      seq($.literal_pattern, '..=', optional('-'), $.integer),

    tuple_pattern: ($) => seq('(', commaSep($._pattern), ')'),

    // ---- literals ---------------------------------------------------------------------------

    identifier: (_) => /[a-zA-Z_][a-zA-Z0-9_]*/,

    field_index: (_) => /[0-9]+/,

    integer: (_) => token(choice(/0[xX][0-9a-fA-F_]+/, /[0-9][0-9_]*/)),

    float: (_) =>
      token(
        choice(
          seq(/[0-9][0-9_]*/, '.', /[0-9][0-9_]*/, optional(seq(/[eE]/, optional(/[+-]/), /[0-9]+/))),
          seq(/[0-9][0-9_]*/, /[eE]/, optional(/[+-]/), /[0-9]+/),
        ),
      ),

    color: (_) => token(choice(/#[0-9a-fA-F]{8}/, /#[0-9a-fA-F]{6}/)),

    boolean: (_) => choice('true', 'false'),

    // "text {expr} text", "{x:.0}": the text after the `:` of an interpolation is a format spec
    string: ($) =>
      seq('"', repeat(choice($.string_content, $.escape_sequence, $.interpolation)), '"'),

    string_content: (_) => token.immediate(prec(1, /[^"\\{]+/)),

    escape_sequence: (_) => token.immediate(/\\(.|\n)/),

    interpolation: ($) =>
      seq(token.immediate('{'), $._expression, optional($.format_spec), '}'),

    format_spec: (_) => seq(':', /[^}\n"]+/),

    // ---- comments ---------------------------------------------------------------------------

    comment: (_) => token(prec(0, /\/\/[^\n]*/)),

    doc_comment: (_) => token(prec(1, /\/\/\/[^\n]*/)),
  },
});
