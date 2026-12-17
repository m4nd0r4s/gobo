; Highlights for Gobo. Later patterns win over earlier ones (Neovim, Helix): general first.

; ---- identifiers ------------------------------------------------------------------------------

(identifier) @variable

((identifier) @variable.builtin
  (#eq? @variable.builtin "self"))

; Capitalised names are types, enum variants and constants
((identifier) @constructor
  (#match? @constructor "^[A-Z]"))

(type_identifier) @type

((type_identifier) @type.builtin
  (#any-of? @type.builtin
    "int" "float" "bool" "string" "Vec2" "Vec3" "Vec4" "Quat" "Color" "Entity" "Option" "Map" "Asset"))

(scoped_identifier
  (identifier) @module
  "::")

(scoped_identifier
  "::"
  (identifier) @variable)

((scoped_identifier
  "::"
  (identifier) @constructor)
  (#match? @constructor "^[A-Z]"))

((scoped_identifier
  (identifier) @type)
  (#match? @type "^[A-Z]"))

; ---- definitions ------------------------------------------------------------------------------

(function_definition name: (identifier) @function)
(system_definition name: (identifier) @function)
(hook_definition name: (identifier) @function)
(validate_definition type: (identifier) @type)
(validate_definition value: (identifier) @variable.builtin)

(struct_definition name: (identifier) @type)
(data_definition name: (identifier) @type)
(ecs_definition name: (identifier) @type)
(behaviour_definition name: (identifier) @type)
(enum_definition name: (identifier) @type)
(trait_definition name: (identifier) @type)
(requires_clause (identifier) @type)
(module_declaration name: (identifier) @module)
(use_asset_declaration name: (identifier) @module)
(test_definition name: (string) @string)

(variant name: (identifier) @constructor)
(variant_tuple_field name: (identifier) @property)
(variant_struct name: (identifier) @property)

(field_definition name: (identifier) @property)
(field_initializer name: (identifier) @property)
(field_pattern name: (identifier) @property)
(query_filter name: (identifier) @property)
(attribute_argument label: (identifier) @property)

(parameter name: (identifier) @variable.parameter)
(closure_parameter (identifier) @variable.parameter)
(generic_parameter name: (type_identifier) @type)
(loop_variable (identifier) @variable)

; ---- uses -------------------------------------------------------------------------------------

(use_declaration (identifier) @module)
(use_list (identifier) @module)

(call_expression
  function: (identifier) @function.call)

(call_expression
  function: (scoped_identifier
    "::"
    (identifier) @function.call .))

(call_expression
  function: (field_expression
    field: (identifier) @function.method.call))

(field_expression field: (identifier) @property)
(field_expression field: (field_index) @number)

(struct_literal type: (identifier) @type)
(struct_literal type: (scoped_identifier (identifier) @type))
(variant_pattern name: (identifier) @constructor)
(struct_pattern name: (identifier) @type)

; ---- attributes -------------------------------------------------------------------------------

(attribute name: (identifier) @attribute)
(attribute name: (keyword_name) @attribute)
(attribute_name (identifier) @attribute)
(attribute_name (keyword_name) @attribute)

; ---- literals ---------------------------------------------------------------------------------

(integer) @number
(float) @number.float
(color) @constant
(boolean) @boolean

(string) @string
(string_content) @string
(escape_sequence) @string.escape
(format_spec) @string.special

(comment) @comment
(doc_comment) @comment.documentation

; ---- keywords ---------------------------------------------------------------------------------

["fn" "coro" "system" "on"] @keyword.function

"return" @keyword.return

["if" "else" "match"] @keyword.conditional

["while" "for" "loop"] @keyword.repeat
(break_expression) @keyword.repeat
(continue_expression) @keyword.repeat

["let" "var" "export" "mut"] @keyword.modifier

["struct" "enum" "trait" "impl" "data" "validate" "requires" "behaviour" "test"] @keyword.type
(ecs_kind) @keyword.type

["use" "module"] @keyword.import
(asset_keyword) @keyword.import
(use_asset_declaration "as" @keyword.import)

(cast_expression "as" @keyword.operator)
["and" "or" "not" "in"] @keyword.operator

(concurrent_keyword) @keyword.coroutine
"wait_until" @keyword.coroutine

(query_keyword) @function.builtin
(access_keyword) @function.builtin

; ---- operators and punctuation ----------------------------------------------------------------

["+" "-" "*" "/" "%" "==" "!=" "<" "<=" ">" ">=" "??" "=" "+=" "-=" "*=" "/=" "?="
 "->" "=>" ".." "..=" "|" "||" "?"] @operator

["(" ")" "[" "]" "{" "}"] @punctuation.bracket

(type_arguments ["<" ">"] @punctuation.bracket)
(generic_parameters ["<" ">"] @punctuation.bracket)
(query_expression ["<" ">"] @punctuation.bracket)
(access_expression ["<" ">"] @punctuation.bracket)
(generic_access_expression ["<" ">"] @punctuation.bracket)

["," ":" ";" "." "::"] @punctuation.delimiter

; these override the generic punctuation above
(attribute "@" @attribute)
(attribute_name "@" @attribute)
(interpolation "{" @punctuation.special)
(interpolation "}" @punctuation.special)
