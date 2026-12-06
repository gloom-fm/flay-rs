def fixture
  case a
  in [x, y] then x
  in {name:} then name
  in Foo => z then z
  end
end

case a
in [x, y] then x
in {name:} then name
in Foo => z then z
end
