; Scopes
[
  (source_file)
  (function_definition)
  (hook_definition)
  (system_definition)
  (validate_definition)
  (test_definition)
  (closure_expression)
  (block)
  (match_arm)
  (for_expression)
  (if_expression)
  (while_expression)
] @local.scope

; Definitions
(function_definition name: (identifier) @local.definition.function)
(parameter name: (identifier) @local.definition.parameter)
(closure_parameter (identifier) @local.definition.parameter)
(loop_variable (identifier) @local.definition.var)
(validate_definition value: (identifier) @local.definition.parameter)

(let_statement pattern: (identifier) @local.definition.var)
(let_condition pattern: (identifier) @local.definition.var)
(match_arm pattern: (identifier) @local.definition.var)

; Bindings inside patterns: lower-case names are bindings, capitalised ones are variants/constants
((tuple_pattern (identifier) @local.definition.var)
  (#match? @local.definition.var "^[a-z_]"))
((variant_pattern (identifier) @local.definition.var)
  (#match? @local.definition.var "^[a-z_]"))
((or_pattern (identifier) @local.definition.var)
  (#match? @local.definition.var "^[a-z_]"))
(field_pattern (identifier) @local.definition.var .)
(field_pattern name: (identifier) @local.definition.var)

(use_list (identifier) @local.definition.import)
(use_declaration (identifier) @local.definition.import)

; References
(identifier) @local.reference
