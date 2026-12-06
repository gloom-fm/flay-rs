def fixture
  case a
  in Integer then b
  in [1, 2] then c
  in {x: 1} then d
  else e
  end
end

case a
in Integer then b
in [1, 2] then c
in {x: 1} then d
else e
end
