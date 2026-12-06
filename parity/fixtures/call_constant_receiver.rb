def fixture
  Foo::Bar.baz(1); Foo::bar; ::Foo.new
end

Foo::Bar.baz(1); Foo::bar; ::Foo.new
