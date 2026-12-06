def fixture
  x.alias_method :a, :b; x.private_class_method :y; x.remove_method :z; method_defined?(:q)
end

x.alias_method :a, :b; x.private_class_method :y; x.remove_method :z; method_defined?(:q)
