def quirks(a = (@@x = 1), *rest)
  @@y = 2
  case a
  in [b,] then b
  end
  list.each { _1 + 1 }
  loop do
    break 1, *rest
    next *rest
  end
  a&.b = 1, 2
  a.c = 1, 2
end
