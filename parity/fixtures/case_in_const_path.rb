def fixture
  case a
  in Foo::Bar then b
  in Foo::Bar[1] then c
  in Foo::Bar(x:) then x
  end
end

case a
in Foo::Bar then b
in Foo::Bar[1] then c
in Foo::Bar(x:) then x
end
