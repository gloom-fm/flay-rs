def fixture
  foo(&Foo); foo(&Foo::Bar)
end

foo(&Foo); foo(&Foo::Bar)
