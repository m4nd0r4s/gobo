[
  (block)
  (field_block)
  (behaviour_body)
  (enum_definition)
  (trait_definition)
  (impl_definition)
  (match_expression)
  (map_expression)
  (struct_literal)
  (variant_struct)
  (use_list)
  (arguments)
  (parameters)
  (attribute_arguments)
  (list_expression)
  (tuple_expression)
  (tuple_pattern)
  (variant_pattern)
  (struct_pattern)
  (variant_tuple)
  (type_arguments)
] @indent.begin

[
  "}"
  ")"
  "]"
] @indent.branch

[
  "}"
  ")"
  "]"
] @indent.end

(comment) @indent.auto
(doc_comment) @indent.auto
(string) @indent.ignore
